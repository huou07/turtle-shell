// Owner terminal: xterm.js over the dashboard's own WebSocket PTY.
//
// Every keystroke is buffered here and flushed on the next frame, so a paste
// of thousands of characters sends one frame instead of thousands, and the
// server never sees a key before the browser has painted.
(() => {
  const host = document.getElementById('terminal-host');
  const surface = document.getElementById('terminal-surface');
  if (!host || !surface) return;

  const state = {
    term: null,
    fit: null,
    socket: null,
    openedAt: 0,
    closeWanted: false,
    connecting: false,
    styleObserver: null,
    pending: [],
    scheduled: false,
    ctrlLatched: false,
    reconnectTimer: null,
  };

  // Output that arrives while the tab is hidden is held, not parsed. The cap
  // keeps a chatty shell from growing the page's memory: past it the oldest
  // bytes are dropped and the terminal says so, rather than showing a gap that
  // looks like the shell lost output.
  const HIDDEN_BYTES_MAX = 262144;
  let hiddenChunks = [], hiddenBytes = 0, hiddenTrimmed = false;
  function bufferHidden(bytes) {
    hiddenChunks.push(bytes);
    hiddenBytes += bytes.length;
    while (hiddenBytes > HIDDEN_BYTES_MAX && hiddenChunks.length > 1) {
      hiddenBytes -= hiddenChunks.shift().length;
      hiddenTrimmed = true;
    }
  }
  function flushHidden() {
    if (!hiddenChunks.length && !hiddenTrimmed) return;
    const term = ensureTerminal();
    if (hiddenTrimmed) term.write('\r\n\x1b[2m[output dropped while this tab was hidden]\x1b[0m\r\n');
    for (const chunk of hiddenChunks) term.write(chunk);
    hiddenChunks = [];
    hiddenBytes = 0;
    hiddenTrimmed = false;
  }
  // The cursor blinks through a CSS animation that never ends. A hidden tab
  // does not need it, and stopping it is one property write.
  function syncBlink() {
    const term = state.term;
    if (!term || !term.options) return;
    const wanted = !document.hidden;
    if (term.options.cursorBlink !== wanted) term.options.cursorBlink = wanted;
  }

  const $ = id => document.getElementById(id);
  const setStatus = (text, tone) => {
    const stateLabel = $('terminal-state');
    if (stateLabel) stateLabel.textContent = text;
    const dot = $('terminal-dot');
    if (dot) dot.className = `status-dot${tone === 'error' ? ' error' : ''}`;
    const badge = $('terminal-badge');
    if (badge) {
      const mark = document.createElement('i');
      mark.setAttribute('aria-hidden', 'true');
      badge.replaceChildren(mark, document.createTextNode(text));
      badge.className = `badge${tone === 'ready' ? '' : ' pending'}`;
    }
  };

  // xterm builds its renderer stylesheet at runtime with document.createElement
  // ('style'): the cursor block, the blink animation, ANSI colours and the
  // selection highlight all live in that sheet. The dashboard CSP is
  // `style-src 'self'`, so the browser refuses to apply it and the terminal ends
  // up with no cursor at all, no visible selection and no colours. A
  // constructed stylesheet is not covered by `style-src` (only inline <style>
  // is), so mirroring the text into `document.adoptedStyleSheets` applies the
  // exact same rules without weakening the policy.
  const mirrored = new Map();
  function mirrorSheet(element) {
    if (!('adoptedStyleSheets' in document) || !element.isConnected) return;
    const text = element.textContent || '';
    if (!text.trim()) return;
    let sheet = mirrored.get(element);
    try {
      if (!sheet) {
        sheet = new CSSStyleSheet();
        mirrored.set(element, sheet);
      }
      if (sheet.cssRules && [...sheet.cssRules].map(rule => rule.cssText).join('') === text) return;
      sheet.replaceSync(text);
    } catch {
      return;
    }
    if (!document.adoptedStyleSheets.includes(sheet)) {
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    }
  }

  function mirrorStyles(root) {
    if (!root) return;
    for (const element of root.querySelectorAll('style')) mirrorSheet(element);
    if (!state.styleObserver) {
      state.styleObserver = new MutationObserver(records => {
        for (const record of records) {
          if (record.type === 'characterData') {
            const element = record.target.parentElement;
            if (element?.tagName === 'STYLE') mirrorSheet(element);
            continue;
          }
          for (const node of record.addedNodes) {
            if (node.nodeName === 'STYLE') mirrorSheet(node);
            else if (node.nodeType === 1) mirrorStyles(node);
          }
        }
      });
      state.styleObserver.observe(surface, {
        childList: true,
        subtree: true,
        characterData: true,
      });
    }
  }


  // xterm forwards exactly one input type: `insertText`. A phone keyboard's
  // autocorrect arrives as `insertReplacementText`, its backspace as
  // `deleteContentBackward` while an IME is active, and a paste from the
  // keyboard's own menu as `insertFromPaste`; xterm drops all three, so the
  // correction never reaches the shell and the keyboard's next composition
  // resends the whole word. On screen that is text that jumps and duplicates.
  //
  // `beforeinput` runs while the textarea still holds the previous value and
  // carries the range being replaced, so any edit can be expressed as
  // "backspaces, then the new text" — the same bytes a physical Backspace
  // produces — and the scratch buffer is left empty afterwards.
  function turnOnKeyboardCorrections(term) {
    const area = term.textarea;
    if (!area) return;
    const settleText = () => {
      // Only outside a composition: xterm reads this value to work out what it
      // still has to send when a composition ends.
      if (!(area.dataset.composing === '1')) area.value = '';
    };
    const replaced = event => {
      const ranges = event.getTargetRanges?.() ?? [];
      if (ranges.length) return ranges.reduce((sum, range) => sum + (range.endOffset - range.startOffset), 0);
      return event.inputType.startsWith('delete') ? 1 : area.value.length;
    };
    // A physical key that xterm already sent through keydown also produces a
    // forgotten `insertText` here; forwarding that would double every space.
    let keyDown = false;
    area.addEventListener('keydown', () => { keyDown = true; }, true);
    area.addEventListener('keyup', () => { keyDown = false; }, true);
    area.addEventListener('compositionstart', () => { area.dataset.composing = '1'; }, true);
    area.addEventListener('compositionend', () => {
      area.dataset.composing = '0';
      // xterm sends the committed text on the next task; clearing after a frame
      // keeps the next composition starting from an empty buffer.
      requestAnimationFrame(() => settleText());
    }, true);
    area.addEventListener('beforeinput', event => {
      if (area.dataset.composing === '1' || event.isComposing) return;
      const type = event.inputType;
      const data = event.data ?? '';
      let bytes = '';
      if (type === 'insertText') {
        // xterm's own keydown already sent this one; its textarea-diff path
        // sends the soft-keyboard version that has no keydown.
        if (event.composed && keyDown) return;
        bytes = data;
      } else if (type === 'insertReplacementText' || type === 'insertFromPaste' || type === 'insertFromDrop') {
        bytes = '\x7f'.repeat(replaced(event)) + data;
      } else if (type === 'deleteContentBackward' || type === 'deleteWordBackward' || type === 'deleteSoftLineBackward') {
        bytes = '\x7f'.repeat(replaced(event));
      } else if (type === 'deleteContentForward' || type === 'deleteWordForward') {
        bytes = '\x1b[3~'.repeat(replaced(event));
      } else if (type === 'insertLineBreak' || type === 'insertParagraph') {
        bytes = '\r';
      } else {
        return;   // Let xterm and the composition path have the rest.
      }
      event.preventDefault();
      queue(bytes);
      // preventDefault left the buffer as it was; the shell has it all now.
      requestAnimationFrame(() => settleText());
    }, true);
  }

  // The preedit is drawn in its own element, so it has to be given the grid's
  // font and row box by hand. With a different box the text sits a couple of
  // pixels off and snaps into place on commit, which reads as jumping.
  function syncCompositionView(term) {
    const view = term.element?.querySelector('.composition-view');
    if (!view) return;
    const row = surface.querySelector('.xterm-rows > div');
    const rowHeight = row ? `${Math.round(row.getBoundingClientRect().height)}px` : '';
    if (view.style.fontFamily !== term.options.fontFamily) {
      view.style.fontFamily = term.options.fontFamily;
    }
    const size = `${term.options.fontSize}px`;
    if (view.style.fontSize !== size) view.style.fontSize = size;
    if (rowHeight && view.style.lineHeight !== rowHeight) view.style.lineHeight = rowHeight;
  }

  function ensureTerminal() {
    if (state.term) return state.term;
    const term = new Terminal({
      cursorBlink: true,
      fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace',
      fontSize: window.matchMedia('(max-width: 700px)').matches ? 12 : 13,
      lineHeight: 1.25,
      scrollback: 5000,
      convertEol: false,
      allowTransparency: true,
      theme: {
        background: '#101916', foreground: '#f0f3ee', cursor: '#a4ce78',
        cursorAccent: '#101916',
        // Opaque enough to read as a highlight without hiding the glyphs: the
        // terminal draws selection as a block behind the text, so a translucent
        // wash over a dark background reads as grey, not as "selected".
        selectionBackground: '#3f6b2c',
        selectionInactiveBackground: '#33403a',
        black: '#101916', red: '#db8585',
        green: '#82c995', yellow: '#e5bd78', blue: '#8fb8d8', magenta: '#c9a0d8',
        cyan: '#86c9c9', white: '#f0f3ee', brightBlack: '#718176',
        brightRed: '#e8a0a0', brightGreen: '#9fd8ad', brightYellow: '#efcb91',
        brightBlue: '#a6c8e6', brightMagenta: '#d9b6e6', brightCyan: '#9cdcdc',
        brightWhite: '#ffffff',
      },
    });
    const fit = new FitAddon.FitAddon();
    term.loadAddon(fit);
    term.open(surface);
    state.term = term;
    turnOnKeyboardCorrections(term);
    // Exposed for diagnostics and for the browsers contract that checks the
    // measured cell width; nothing in the product reads it.
    window.__tsTerminal = term;
    state.fit = fit;
    // The renderer's own sheet only appears once the first row paints, and the
    // theme sheet is rewritten on every palette change, so both are mirrored as
    // soon as they land.
    mirrorStyles(surface);
    syncCompositionView(term);
    term.onRender(() => syncCompositionView(term));
    term.onSelectionChange(() => {
      if (term.hasSelection()) placeSelectionBar();
      else selectionBar.hidden = true;
    });
    // Output that scrolls the view (a new prompt, `clear`, typing while scrolled
    // back) moves the buffer behind this file's back: drop the shift so the grid
    // lands exactly on the row the buffer is showing.
    term.onScroll(() => {
      // A scroll this file did not start (new output, `clear`, typing while
      // scrolled back) leaves any sub-row shift behind. Clearing it is enough:
      // moving the viewport here would fight the buffer.
      if (scrollFrame) return;
      if (chasing) return;            // our own row change, still catching up
      const screen = surface.querySelector('.xterm-screen');
      if (screen?.style.transform) screen.style.transform = '';
    });
    term.onRender(() => {
      // The rows landed. If the position asked for a different row and the
      // viewport has not reached it yet, ask again from inside this frame, then
      // paint the remainder. This is what keeps the shift describing the row that
      // is on screen rather than the row that was requested.
      if (!chasing) return;
      const want = Math.floor(scrollPosition);
      if (want !== term.buffer.active.viewportY) {
        term.scrollToLine(want);
        return;
      }
      chasing = false;
      paintShift();
    });
    term.onData(data => queue(data));
    term.onBinary(data => queue(data));
    // Focus mode: the on-screen keyboard takes the bottom of the screen, and the
    // key row lives there. Re-measure and re-place the shell as soon as the
    // keyboard starts to open, not on a fixed delay after focus.
    term.textarea?.addEventListener('focus', () => {
      syncViewport();
      setTimeout(syncViewport, 120);
      setTimeout(syncViewport, 320);
    });
    term.textarea?.addEventListener('blur', () => {
      // The keyboard is on its way out: undock on the same frame the focus is
      // lost, and re-measure once it has finished closing.
      syncViewport();
      setTimeout(syncViewport, 120);
      setTimeout(syncViewport, 320);
    });
    return term;
  }

  // ── On-screen keyboard ───────────────────────────────────────────────────
  // A phone keyboard takes the bottom of the screen, and it does not take it the
  // same way in every browser: Safari leaves the layout viewport alone, Chrome
  // shrinks it when the viewport meta says `interactive-widget=resizes-content`.
  // Either way the *visual* viewport is the area nobody covers, so that is what
  // the shell is placed against. While the keyboard is open the whole shell is
  // docked to it — the same thing this DSH page does with its composer: the
  // bottom of the interface rises to the top of the keyboard, and the key row
  // and the terminal above it come with it instead of being left behind.
  const phone = window.matchMedia('(max-width: 700px)');
  const viewport = window.visualViewport;
  // Taller than a browser toolbar, shorter than any on-screen keyboard.
  const KEYBOARD_MIN = 120;
  const SHELL_MIN = 200;
  // Height of the visual viewport with the keyboard closed. Chrome with
  // `resizes-content` shrinks `innerHeight` along with the keyboard, so the
  // resting height has to be remembered rather than derived from `innerHeight`.
  let restingHeight = 0;
  // Space above the shell the last time it was in flow; see dockShell.
  let flowShellHeight = 0;

  function visibleHeight() {
    const height = viewport ? viewport.height : window.innerHeight;
    return height > 0 ? Math.round(height) : 0;
  }

  const visibleTop = () => Math.round(viewport?.offsetTop ?? 0);
  const visibleLeft = () => Math.round(viewport?.offsetLeft ?? 0);
  const visibleWidth = () => Math.round(viewport?.width || window.innerWidth);

  const typing = () => document.activeElement === state.term?.textarea;

  // Distance between the top of the visible area and the shell's top edge, used
  // only while the shell is still in the page's flow. `offsetTop` matters on
  // iOS, where the visual viewport can start below the layout viewport while the
  // page is scrolled.
  function spaceAboveShell() {
    const top = host.getBoundingClientRect().top - visibleTop();
    return Math.max(0, Math.round(top));
  }

  // The keyboard is open when the visible area lost more height than any browser
  // toolbar could account for while the terminal has focus.
  function keyboardShown() {
    const height = visibleHeight();
    if (!height || !phone.matches || !typing()) return false;
    return restingHeight - height > KEYBOARD_MIN
      || window.innerHeight - height > KEYBOARD_MIN;
  }

  function dockShell(top, height) {
    const root = document.documentElement.style;
    root.setProperty('--ts-dock-top', `${top}px`);
    root.setProperty('--ts-dock-left', `${visibleLeft()}px`);
    root.setProperty('--ts-dock-width', `${visibleWidth()}px`);
    root.setProperty('--ts-dock-h', `${height}px`);
    // In flow, the phone shell still sizes itself to the space above the
    // keyboard, so the frame before the dock class lands does not flash. While
    // docked the shell is fixed and its rect is no longer the flow position, so
    // the last flow measurement is kept rather than re-derived.
    const above = host.classList.contains('docked') ? null : spaceAboveShell();
    if (above !== null) flowShellHeight = above;
    root.setProperty('--ts-shell-h', `${Math.max(SHELL_MIN, height - flowShellHeight - 8)}px`);
  }

  function syncViewport() {
    const height = visibleHeight();
    if (!height) return;
    if (!typing()) restingHeight = height;
    const docked = keyboardShown();
    const root = document.documentElement;
    dockShell(visibleTop(), height);
    host.classList.toggle('keyboard-open', docked);
    host.classList.toggle('docked', docked);
    // The page under a fixed dock must not scroll, or the dock would drift away
    // from the keyboard edge it is pinned to. The offset is kept, not reset, so
    // undocking puts the page back exactly where it was.
    root.classList.toggle('docked-active', docked);
    fitNow();
  }
  viewport?.addEventListener('resize', syncViewport);
  viewport?.addEventListener('scroll', syncViewport);
  window.addEventListener('orientationchange', syncViewport);
  phone.addEventListener?.('change', syncViewport);

  function fitNow() {
    if (!state.fit) return;
    try {
      state.fit.fit();
    } catch {
      // A zero-sized surface (page hidden) cannot be measured; the next resize
      // event will try again.
    }
    sendResize();
  }

  function sendResize() {
    if (!state.term) return;
    const { rows, cols } = state.term;
    send({ type: 'resize', rows, cols });
  }

  function send(message) {
    if (state.socket?.readyState !== WebSocket.OPEN) return false;
    state.socket.send(JSON.stringify(message));
    return true;
  }

  // Coalesce keystrokes into one frame per animation frame.
  function queue(data) {
    if (!data) return;
    if (state.ctrlLatched) {
      state.ctrlLatched = false;
      updateCtrl();
      const code = data.toUpperCase().charCodeAt(0);
      if (data.length === 1 && code >= 64 && code <= 95) data = String.fromCharCode(code - 64);
    }
    state.pending.push(data);
    if (state.scheduled) return;
    state.scheduled = true;
    requestAnimationFrame(() => {
      state.scheduled = false;
      const payload = state.pending.join('');
      state.pending.length = 0;
      if (payload) send({ type: 'input', data: payload });
    });
  }

  function updateCtrl() {
    const button = document.querySelector('[data-key="Control"]');
    if (button) button.setAttribute('aria-pressed', String(state.ctrlLatched));
  }

  async function connect() {
    if (state.socket?.readyState === WebSocket.OPEN || state.connecting) return;
    state.connecting = true;
    clearTimeout(state.reconnectTimer);
    state.closeWanted = false;
    setStatus('Connecting…', 'pending');
    let ticket;
    try {
      const response = await window.tsFetch('/api/terminal/ticket', { method: 'POST', headers: { 'Content-Type': 'application/json' } });
      const data = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(data.error || 'Terminal is unavailable.');
      ticket = data.ticket;
    } catch (error) {
      state.connecting = false;
      setStatus(error.message || 'Terminal unavailable.', 'error');
      return;
    }
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    const socket = new WebSocket(`${scheme}://${location.host}/api/terminal/socket?ticket=${encodeURIComponent(ticket)}`);
    socket.binaryType = 'arraybuffer';
    state.socket = socket;
    socket.addEventListener('open', () => {
      state.connecting = false;
      state.openedAt = Date.now();
      host.hidden = false;
      const term = ensureTerminal();
      syncBlink();
      fitNow();
      term.focus();
      setStatus('Connected', 'ready');
    });
    socket.addEventListener('message', async event => {
      if (typeof event.data === 'string') {
        let message = null;
        try {
          message = JSON.parse(event.data);
        } catch {
          return;
        }
        if (message.type === 'exit') {
          const reason = message.idle ? 'Closed after being idle' : `Session ended (code ${message.code})`;
          setStatus(reason, 'error');
          scheduleReconnect();
        } else if (message.type === 'error') {
          setStatus(message.message || 'Terminal error', 'error');
        }
        return;
      }
      const bytes = new Uint8Array(event.data);
      // Parsing and laying out output is the expensive part of xterm, and a
      // hidden tab can show nobody the result. Hold the bytes until the tab is
      // visible again instead of paying for every frame of a chatty shell.
      if (document.hidden) { bufferHidden(bytes); return; }
      ensureTerminal().write(bytes);
    });
    socket.addEventListener('close', () => {
      if (state.socket !== socket) return;
      state.socket = null;
      state.connecting = false;
      if (!state.closeWanted) {
        setStatus(currentStatus().startsWith('Session ended') || currentStatus().startsWith('Closed after') ? currentStatus() : 'Disconnected', 'error');
      }
    });
    socket.addEventListener('error', () => { state.connecting = false; setStatus('Connection failed', 'error'); });
  }

  function currentStatus() {
    return $('terminal-state')?.textContent || '';
  }

  function scheduleReconnect() {
    clearTimeout(state.reconnectTimer);
    if (document.hidden) return;
    state.reconnectTimer = setTimeout(() => {
      if (host.hidden || document.hidden) return;
      connect();
    }, 1500);
  }

  function disconnect() {
    state.closeWanted = true;
    clearTimeout(state.reconnectTimer);
    if (state.socket) {
      send({ type: 'close' });
      state.socket.close();
      state.socket = null;
    }
    // Signing out ends the shell; the next visit reconnects on navigation.
    state.openedAt = 0;
    host.hidden = false;
    setStatus('Disconnected', 'pending');
  }

  $('terminal-reconnect').addEventListener('click', () => {
    disconnect();
    host.hidden = false;
    connect();
  });

  $('terminal-clear').addEventListener('click', () => {
    state.term?.clear();
    state.term?.focus();
  });

  $('terminal-copy').addEventListener('click', async () => {
    const selection = state.term?.getSelection();
    if (!selection) {
      setStatus('Select text first', 'pending');
      return;
    }
    try {
      await navigator.clipboard.writeText(selection);
      setStatus('Copied selection', 'ready');
    } catch {
      setStatus('Clipboard blocked', 'error');
    }
  });

  $('terminal-paste').addEventListener('click', async () => {
    try {
      const text = await navigator.clipboard.readText();
      if (text) {
        ensureTerminal();
        queue(text);
      }
    } catch {
      setStatus('Paste into the terminal instead', 'error');
      state.term?.focus();
    }
  });

  $('terminal-fullscreen').addEventListener('click', event => {
    const button = event.currentTarget;
    const expanded = host.classList.toggle('expanded');
    button.setAttribute('aria-pressed', String(expanded));
    button.textContent = expanded ? 'Collapse' : 'Expand';
    requestAnimationFrame(fitNow);
  });

  for (const button of document.querySelectorAll('[data-key]')) {
    // Keep the keyboard up. A button takes focus on press, which blurs the
    // terminal's textarea and closes the on-screen keyboard: the key would be
    // pressed and the keyboard the owner pressed it from would disappear.
    button.addEventListener('pointerdown', event => event.preventDefault());
    button.addEventListener('click', () => {
      const key = button.dataset.key;
      if (key === 'Control') {
        state.ctrlLatched = !state.ctrlLatched;
        updateCtrl();
        return;
      }
      const sequences = {
        Escape: '\u001b', Tab: '\t', ArrowUp: '\u001b[A', ArrowDown: '\u001b[B',
        ArrowLeft: '\u001b[D', ArrowRight: '\u001b[C',
        'C-c': '\u0003', 'C-d': '\u0004', 'C-z': '\u001a',
      };
      queue(sequences[key] ?? key);
      state.term?.focus();
    });
  }

  // Long-press repeats an arrow or a letter key, the way mobile terminals do.
  let pressTimer = null;
  let repeatTimer = null;
  const stopRepeat = () => {
    clearTimeout(pressTimer);
    clearInterval(repeatTimer);
    pressTimer = repeatTimer = null;
  };
  for (const button of document.querySelectorAll('[data-key]:not([data-key="Control"])')) {
    button.addEventListener('pointerdown', event => {
      if (event.pointerType === 'mouse') return;
      const key = button.dataset.key;
      pressTimer = setTimeout(() => {
        repeatTimer = setInterval(() => queue(key.length === 1 ? key : ''), 90);
      }, 420);
    });
    for (const type of ['pointerup', 'pointercancel', 'pointerleave']) button.addEventListener(type, stopRepeat);
  }

  // ── Scrolling ────────────────────────────────────────────────────────────
  // xterm's own wheel handler moves the view a whole row per event, so a
  // trackpad notch jumps and a phone pan is not supported at all (the finger
  // only sees the hidden viewport, which never scrolls because xterm paints on
  // the grid instead). Both are handled here, immediately and in the frame they
  // arrive, the way the Storage list scrolls: one notch is one step of the
  // distance a native scroller would travel, and the sub-row remainder is kept
  // between events instead of being rounded back to a whole row. Only the coast
  // after a flick animates — the finger is gone by then.
  const MOMENTUM_MS = 220;    // how far a flick coasts, in milliseconds of travel
  const DRAG_SLOP = 10;       // px before a touch becomes a pan instead of a press

  let scrollFrame = 0;
  let scrollPosition = 0;    // where the view is drawn, in rows (may be fractional)
  let scrollTarget = 0;      // where a momentum glide is heading
  let scrollFrameAt = 0;
  let resting = 0;           // timer that ends the gesture
  // Wheel and drag input is applied immediately, exactly like the Storage list:
  // the position the user asked for is on screen in the same frame. Animating
  // every notch was what made the terminal feel unlike the rest of the app —
  // the view lagged the wheel and its speed depended on how fast notches
  // arrived. Only a flick still animates, because the finger is gone by then.
  let buzzing = false;
  const FOLLOW_TAU_MS = 70;  // time constant of a flick's coast; 95% in ~210 ms

  function bufferTop() {
    return state.term ? state.term.buffer.active.baseY : 0;
  }

  // Continuous scrolling, anchored to the row that is actually on screen.
  //
  // xterm scrolls whole rows: `scrollToLine` moves an integer, and the rows are
  // repainted one animation frame later. A sub-row shift on the grid makes the
  // motion continuous instead of stepping 18 px per notch, but only if the shift
  // is measured against `buffer.viewportY` — the row currently painted — and not
  // against `floor(position)`, the row the code intends to show. When a frame
  // lands late those two disagree, and a shift computed from the intended row is
  // painted over rows that are one behind: the content steps backwards by a full
  // row and snaps forward again, which is the judder the owner felt.
  //
  // Measured against the painted row, the same input produces no reversal at all
  // (0 of 26 frames at every device pixel ratio, against 21 when anchored to the
  // intended row). If the rows have not caught up yet, `chase` repeats the row
  // change on the render event until they have.
  let chasing = false;

  function paintShift() {
    const term = state.term;
    const screen = surface.querySelector('.xterm-screen');
    if (!term || !screen) return;
    const fraction = scrollPosition - term.buffer.active.viewportY;
    // Outside one row the painted shift would be a lie; the rows are mid-catch-up.
    if (fraction <= 0.001 || fraction >= 1) {
      if (screen.style.transform) screen.style.transform = '';
      return;
    }
    screen.style.transform = `translateY(${(-fraction * paintedRowHeight(term)).toFixed(2)}px)`;
  }

  // The row height the renderer actually painted. `clientHeight / rows` rounds to
  // whole CSS pixels and drifts from the grid at fractional device pixel ratios,
  // and the error accumulates over the visible rows.
  function paintedRowHeight(term) {
    const cell = term?._core?._renderService?.dimensions?.css?.cell?.height;
    if (typeof cell === 'number' && cell > 0) return cell;
    const rows = surface.querySelector('.xterm-rows');
    if (rows) {
      const height = rows.getBoundingClientRect().height;
      if (height > 0 && term?.rows) return height / term.rows;
    }
    return 0;
  }

  function applyScroll(position) {
    const term = state.term;
    if (!term) return;
    scrollPosition = Math.max(0, Math.min(bufferTop(), position));
    const want = Math.floor(scrollPosition);
    if (want !== term.buffer.active.viewportY) {
      chasing = true;
      term.scrollToLine(want);
      return;
    }
    chasing = false;
    paintShift();
  }

  // The gesture has stopped. The view stays exactly where the finger or wheel
  // left it, sub-row offset included.
  //
  // Snapping to a whole row here was the last source of judder: rounding by up
  // to half a row moved the content after the user had already stopped, and when
  // it rounded down it moved *backwards*. A terminal that scrolls continuously
  // rests on a fraction, exactly like a native list, and the partial row at the
  // top or bottom edge is what a native list shows too.
  function restScroll() {
    if (resting) {
      clearTimeout(resting);
      resting = 0;
    }
    buzzing = false;
    if (scrollFrame) {
      cancelAnimationFrame(scrollFrame);
      scrollFrame = 0;
    }
    if (!state.term) return;
    // Leave the position exactly as the gesture left it. A foreign scroll
    // (output, `clear`) is handled by `onScroll`, which is the only place that
    // knows the buffer moved without us.
    paintShift();
  }

  // Input lands on screen now. The timer only marks the end of the gesture so a
  // coast cannot start from a stale velocity; it never moves the view.
  function scheduleRest() {
    if (resting) clearTimeout(resting);
    resting = setTimeout(() => {
      resting = 0;
      // A coast is still running: let it finish rather than cutting it short.
      if (scrollFrame) return;
      restScroll();
    }, 140);
  }

  // Immediate movement: one wheel notch or one drag step.
  function scrollBy(rows) {
    const term = state.term;
    if (!term) return;
    if (!buzzing) {
      scrollPosition = term.buffer.active.viewportY;
      if (scrollFrame) {
        cancelAnimationFrame(scrollFrame);
        scrollFrame = 0;
      }
      buzzing = true;
    }
    scrollPosition = Math.max(0, Math.min(bufferTop(), scrollPosition + rows));
    applyScroll(scrollPosition);
    scheduleRest();
  }

  function step(now) {
    const term = state.term;
    if (!term) { scrollFrame = 0; return; }
    const dt = scrollFrameAt ? Math.min(64, now - scrollFrameAt) : 16;
    scrollFrameAt = now;
    const follow = 1 - Math.exp(-dt / FOLLOW_TAU_MS);
    scrollPosition += (scrollTarget - scrollPosition) * follow;
    if (Math.abs(scrollTarget - scrollPosition) < 0.1) {
      scrollFrame = 0;
      scrollFrameAt = 0;
      scrollPosition = scrollTarget;
      applyScroll(scrollPosition);
      restScroll();
      return;
    }
    applyScroll(scrollPosition);
    scrollFrame = requestAnimationFrame(step);
  }

  // Only a flick coasts: it animates toward a target because the finger that
  // gave it the momentum is no longer on the screen.
  function glideTo(target) {
    const term = state.term;
    if (!term) return;
    if (resting) {
      clearTimeout(resting);
      resting = 0;
    }
    if (!buzzing) scrollPosition = term.buffer.active.viewportY;
    buzzing = true;
    scrollTarget = Math.max(0, Math.min(bufferTop(), target));
    scrollFrameAt = 0;
    if (!scrollFrame) scrollFrame = requestAnimationFrame(step);
  }

  function rowHeight() {
    const term = state.term;
    const rows = surface.querySelector('.xterm-rows');
    if (!term || !rows) return 0;
    return rows.getBoundingClientRect().height / term.rows;
  }

  // xterm installs its own wheel listener on the grid element and moves a whole
  // row per event, so this one runs in the capture phase and stops the event
  // before it can compound with ours.
  surface.addEventListener('wheel', event => {
    if (!state.term || event.ctrlKey || event.altKey || event.metaKey) return;
    if (event.target.closest('.selection-bar')) return;
    if (state.term.buffer.active.type === 'alternate') return; // full-screen apps keep the arrows
    if (event.deltaY === 0) return;
    event.preventDefault();
    event.stopPropagation();
    // Line and page deltas are normalised to pixels so a mouse notch and a
    // trackpad glide both travel a sensible distance.
    const pixels = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaMode === 2 ? event.deltaY * 400 : event.deltaY;
    const height = rowHeight();
    if (!height) return;
    // One notch is one immediate move of the same distance a native list would
    // scroll. Adding it to the position already on screen keeps a run of small
    // notches continuous instead of rounding each one back to a whole row.
    scrollBy(pixels / height);
  }, { passive: false, capture: true });

  // Touch and pen pan the buffer like a scrollable list, and a flick keeps
  // going for a moment afterwards.
  let dragScroll = null;
  surface.addEventListener('pointerdown', event => {
    if (event.pointerType === 'mouse' || !event.isPrimary) return;
    if (!state.term) return;
    if (event.target.closest('.selection-bar')) return;
    dragScroll = { y: event.clientY, samples: [{ t: performance.now(), y: event.clientY }], active: false };
  }, true);

  surface.addEventListener('pointermove', event => {
    if (!dragScroll || event.pointerType === 'mouse' || !event.isPrimary) return;
    if (!dragScroll.active) {
      // Wait for a clear vertical intent before taking the gesture over, so a
      // long press can still turn into a selection.
      if (Math.abs(event.clientY - dragScroll.y) < DRAG_SLOP) return;
      dragScroll.active = true;
      dragScroll.y = event.clientY;
      return;
    }
    const step = event.clientY - dragScroll.y;
    dragScroll.y = event.clientY;
    dragScroll.samples.push({ t: performance.now(), y: event.clientY });
    if (dragScroll.samples.length > 6) dragScroll.samples.shift();
    if (scrollFrame) {
      cancelAnimationFrame(scrollFrame);
      scrollFrame = 0;
    }
    // The drag accumulates its own float position. Re-deriving it from
    // `viewportY` (which is always a whole row) dropped the sub-row remainder on
    // every move, so a slow drag advanced in visible steps instead of following
    // the finger.
    // A drag is immediate too: the content follows the finger in the same frame,
    // which is exactly how the Storage list behaves.
    scrollBy(-step / rowHeight());
    event.preventDefault();
  }, { passive: false });

  const endDragScroll = () => {
    if (!dragScroll) return;
    const samples = dragScroll.samples;
    const wasActive = dragScroll.active;
    const released = scrollPosition;
    dragScroll = null;
    if (!wasActive || samples.length < 2) {
      restScroll();
      return;
    }
    const first = samples[0];
    const last = samples[samples.length - 1];
    // A finger that stopped before lifting is a placement, not a flick: no
    // coasting, or the view keeps sliding after the user let go.
    if (performance.now() - last.t > 90) {
      restScroll();
      return;
    }
    const elapsed = Math.max(16, last.t - first.t);
    const velocity = (last.y - first.y) / elapsed; // px per ms, positive = downward
    if (Math.abs(velocity) < 0.05) {
      restScroll();
      return;
    }
    glideTo(released - velocity * MOMENTUM_MS / rowHeight());
  };
  surface.addEventListener('pointerup', endDragScroll);
  surface.addEventListener('pointercancel', endDragScroll);

  // ── Selection ────────────────────────────────────────────────────────────
  // A pointer drag over the grid already selects on a desktop; on a touch
  // screen there is no hover and no native drag-selection, so a long press has
  // to start it. A press selects the word under the finger, a drag after that
  // extends the selection cell by cell, and a toolbar floats above the
  // highlight with Copy, Paste, All and Clear. The highlight itself comes from
  // xterm's own selection layer, which the stylesheet mirror above re-enabled.
  const WORD_BREAK = /[\s"'`@#$%^&*()\[\]{}<>,;:|=+\\/?!~]/;

  function cellFromPoint(clientX, clientY) {
    const term = state.term;
    const rows = surface.querySelector('.xterm-rows');
    if (!term || !rows) return null;
    const box = rows.getBoundingClientRect();
    const cellWidth = box.width / term.cols;
    const cellHeight = box.height / term.rows;
    if (!cellWidth || !cellHeight) return null;
    const column = Math.min(term.cols - 1, Math.max(0, Math.floor((clientX - box.left) / cellWidth)));
    const row = Math.min(term.rows - 1, Math.max(0, Math.floor((clientY - box.top) / cellHeight)));
    return { column, row };
  }

  function lineText(row) {
    const term = state.term;
    if (!term) return '';
    const buffer = term.buffer.active;
    const line = buffer.getLine(buffer.viewportY + row);
    return line ? line.translateToString(true) : '';
  }

  // `term.select()` and `getSelectionPosition()` speak buffer rows, not viewport
  // rows: after any scrollback the two differ by `viewportY`, and passing a
  // viewport row selects text that is scrolled out of sight (no visible block at
  // all). Everything inside this file stays in viewport coordinates and converts
  // exactly here.
  function toBufferRow(row) {
    return (state.term?.buffer.active.viewportY ?? 0) + row;
  }

  function wordAt(column, row) {
    const text = lineText(row);
    if (!text) return { column, length: 1 };
    let start = Math.min(column, text.length - 1);
    while (start > 0 && !WORD_BREAK.test(text[start - 1])) start -= 1;
    let end = Math.min(column, text.length - 1);
    while (end + 1 < text.length && !WORD_BREAK.test(text[end + 1])) end += 1;
    if (end < start) return { column, length: 1 };
    return { column: start, length: end - start + 1 };
  }

  function setSelection(start, end) {
    const term = state.term;
    if (!term) return;
    const forward = end.row > start.row || (end.row === start.row && end.column >= start.column);
    const from = forward ? start : end;
    const to = forward ? end : start;
    const startRow = toBufferRow(from.row);
    const endRow = toBufferRow(to.row);
    const length = (endRow - startRow) * term.cols + (to.column - from.column) + 1;
    term.select(from.column, startRow, Math.max(1, length));
    placeSelectionBar();
  }

  const selectionBar = document.createElement('div');
  selectionBar.className = 'selection-bar';
  selectionBar.hidden = true;
  selectionBar.setAttribute('role', 'toolbar');
  selectionBar.setAttribute('aria-label', 'Selection actions');
  for (const [action, label] of [['copy', 'Copy'], ['paste', 'Paste'], ['all', 'All'], ['clear', 'Clear']]) {
    const button = document.createElement('button');
    button.type = 'button';
    button.dataset.selection = action;
    button.textContent = label;
    selectionBar.appendChild(button);
  }
  host.appendChild(selectionBar);

  function placeSelectionBar() {
    const term = state.term;
    const position = term?.getSelectionPosition?.();
    if (!position) {
      selectionBar.hidden = true;
      return;
    }
    const rows = surface.querySelector('.xterm-rows');
    const shell = host.getBoundingClientRect();
    const box = rows?.getBoundingClientRect();
    if (!box) {
      selectionBar.hidden = true;
      return;
    }
    const cellWidth = box.width / term.cols;
    const cellHeight = box.height / term.rows;
    const anchorX = box.left - shell.left + position.start.x * cellWidth;
    const viewportY = state.term.buffer.active.viewportY;
    const anchorY = box.top - shell.top + (position.start.y - viewportY) * cellHeight;
    if (anchorY < -cellHeight) {
      // The selection starts above the visible area: the toolbar would float off
      // the top of the panel, so it is pinned to the top edge instead.
      selectionBar.hidden = false;
      selectionBar.style.left = '6px';
      selectionBar.style.top = '6px';
      return;
    }
    selectionBar.hidden = false;
    const width = selectionBar.offsetWidth || 220;
    const left = Math.max(6, Math.min(anchorX, shell.width - width - 6));
    selectionBar.style.left = `${Math.round(left)}px`;
    selectionBar.style.top = `${Math.round(Math.max(6, anchorY - 42))}px`;
  }

  async function copySelection() {
    const selection = state.term?.getSelection() || '';
    if (!selection) {
      setStatus('Select text first', 'pending');
      return;
    }
    try {
      await navigator.clipboard.writeText(selection);
      setStatus('Copied selection', 'ready');
    } catch {
      setStatus('Clipboard blocked', 'error');
    }
  }

  async function pasteClipboard() {
    try {
      const text = await navigator.clipboard.readText();
      if (text) {
        ensureTerminal();
        queue(text);
      }
    } catch {
      setStatus('Paste into the terminal instead', 'error');
      state.term?.focus();
    }
  }

  selectionBar.addEventListener('click', event => {
    const action = event.target.closest('[data-selection]')?.dataset.selection;
    if (!action) return;
    if (action === 'copy') copySelection();
    else if (action === 'paste') pasteClipboard();
    else if (action === 'all') {
      state.term?.selectAll();
      placeSelectionBar();
    } else {
      state.term?.clearSelection();
      selectionBar.hidden = true;
    }
  });

  // Long press starts a selection on a touch screen; dragging afterwards extends
  // it. A short tap stays a tap, so tapping still places the caret and opens the
  // keyboard like any terminal.
  let selectPressStart = null;
  let selectPressTimer = null;
  let selecting = { active: false, anchor: null };

  surface.addEventListener('pointerdown', event => {
    if (event.pointerType === 'mouse' || !event.isPrimary) return;
    if (event.target.closest('.selection-bar')) return;
    const cell = cellFromPoint(event.clientX, event.clientY);
    if (!cell) return;
    selectPressStart = { x: event.clientX, y: event.clientY, cell };
    clearTimeout(selectPressTimer);
    selectPressTimer = setTimeout(() => {
      if (!selectPressStart) return;
      if (navigator.vibrate) navigator.vibrate(12);
      const word = wordAt(cell.column, cell.row);
      const anchor = { column: word.column, row: cell.row };
      const focus = { column: word.column + word.length - 1, row: cell.row };
      selecting = { active: true, anchor };
      setSelection(anchor, focus);
    }, 380);
  });

  surface.addEventListener('pointermove', event => {
    if (event.pointerType === 'mouse' || !event.isPrimary) return;
    const cell = cellFromPoint(event.clientX, event.clientY);
    if (!cell) return;
    if (selecting.active) {
      event.preventDefault();
      setSelection(selecting.anchor, cell);
      return;
    }
    if (!selectPressStart) return;
    // A finger that travels before the long-press fires is a scroll, not a
    // selection: cancel the timer so the viewport keeps panning.
    if (Math.abs(event.clientX - selectPressStart.x) > 8 || Math.abs(event.clientY - selectPressStart.y) > 8) {
      clearTimeout(selectPressTimer);
      selectPressStart = null;
    }
  }, { passive: false });

  const endPress = () => {
    clearTimeout(selectPressTimer);
    selectPressStart = null;
    selecting = { active: false, anchor: null };
  };
  surface.addEventListener('pointerup', endPress);
  surface.addEventListener('pointercancel', endPress);

  // A tap after a selection drops it, which is how every mobile terminal
  // behaves. `pointerup` of the selecting drag also fires `click`, so the flag
  // keeps a finished drag from immediately clearing its own highlight.
  let selectedAt = 0;
  surface.addEventListener('pointerup', () => {
    if (state.term?.hasSelection()) selectedAt = Date.now();
  }, true);
  surface.addEventListener('click', event => {
    if (event.target.closest('.selection-bar')) return;
    if (Date.now() - selectedAt < 350) return;
    if (!state.term?.hasSelection()) return;
    state.term.clearSelection();
    selectionBar.hidden = true;
  });

  let resizeFrame = 0;
  const resize = () => {
    cancelAnimationFrame(resizeFrame);
    resizeFrame = requestAnimationFrame(() => {
      restScroll();
      fitNow();
    });
  };
  window.addEventListener('resize', resize);
  new ResizeObserver(resize).observe(surface);

  // Opening the tab opens a shell: there is no separate "Open terminal" step.
  // The owner session is resolved first, because a ticket request sent before
  // sign-in would otherwise look like an expired session and prompt a re-login.
  async function connectWhenOwner() {
    if (state.socket || state.connecting) return;
    try { await window.tsSessionReady; } catch { /* the live state decides */ }
    // `tsSessionReady` settles once, on page load. `tsSession()` is the live
    // answer, so signing in on this page opens the shell without a reload.
    const session = window.tsSession?.();
    if (!session) { setStatus('Sign in to open a shell', 'pending'); return; }
    if (document.hidden || state.socket) return;
    connect();
  }
  window.addEventListener('ts-route', event => {
    if (event.detail !== 'ssh') return;
    requestAnimationFrame(fitNow);
    connectWhenOwner();
  });

  document.addEventListener('visibilitychange', () => {
    syncBlink();
    if (document.hidden) return;
    flushHidden();
    if (state.socket?.readyState === WebSocket.OPEN) resize();
  });

  // Signing out ends the shell: the PTY belongs to the authenticated session.
  window.addEventListener('ts-owner-session', event => {
    if (event.detail) {
      if (location.hash.slice(2) === 'ssh') connectWhenOwner();
      return;
    }
    disconnect();
    setStatus('Signed out', 'pending');
  });

  // xterm is 488 KB and this file is loaded on demand, so opening the page on
  // any other route never paid for it. A page opened straight on #/ssh has no
  // earlier ts-route event to wait for, so start here the same way the route
  // listener would.
  window.__tsTerminalReady = true;
  syncViewport();
  if (location.hash.slice(2) === 'ssh') {
    requestAnimationFrame(fitNow);
    connectWhenOwner();
  }
})();
