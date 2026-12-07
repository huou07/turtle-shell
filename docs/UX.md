# UX contract

## Preserve the established design

Reuse web/static/style.css and navigation.css tokens: dark green surfaces,
green accent, light theme, compact panels, sidebar, branding and visible focus.
Keep existing route names, except System, which Home absorbed: the machine,
memory and graphics panels now live on Home so one page answers "what is this
host doing". Files becomes NAS with an icon grid; Storage is the complete host
file manager. SSH is labelled Terminal and opens a real shell inside the
dashboard rather than linking to Cockpit. Permissions reports the host firewall.
Cockpit is no longer referenced anywhere: the owner uninstalled it, so the
Services page inspects units here and points at Applications for start/stop.
Do not scatter security controls across pages.
The green palette is the owner's stated preference (2026-12-04), not a
deduction from a design library. Design-tool recommendations (for example
`design_recommend` returning a blue or neutral system) are candidates that lose
against this contract; keep the existing dark green surfaces and green accent
unless the owner asks for a change.
Do not introduce a frontend framework or replace branding for this work.
Source inspection is not visual acceptance; capture desktop and 360px CI screenshots.

Primary user is the machine owner using mouse, keyboard or touch. There is no
second UI for another principal: single-user mode has one account.

## Dashboard telemetry

The home dashboard samples the host once per refresh and renders one card per
metric: CPU, RAM, Storage, GPU, Swap, CPU power, Fan and Network (the combined
up/down rate, with both directions spelled out underneath). Every card follows the
same three surfaces — headline value, a one-line note naming the source, and a
progress bar when a percentage exists. The Fan card headlines the fan
percentage derived from the kernel's rated ceiling (`fan*_max`) with a bar, and
the note names every fan with its own percentage and RPM; a fan whose driver
exposes no ceiling shows RPM only rather than a fabricated 100%. A fan figure
appears once, on its card, and never again in the Machine panel. A host with no fan sensor shows `N/A` and a
reason, never `0 RPM`, because a stopped fan and a missing sensor are different
claims. Metric cards are independent of each other: hiding one through Settings →
Visible metrics must leave the rest of the sample and the refresh cadence intact.
Fans and the Network rate ride the existing `/api/metrics` payload, so adding
them costs no extra request or mobile data. A rate the host can measure is never
painted as `—`: the first sample after sign-in or a return to the tab measures a
short window of its own, so CPU% and the network rate are numbers from the first
frame. App icons are downloaded once per app and reused across the 15 s refresh
instead of being refetched with every rebuild of the app grid.

Home is also the old System page: Machine, Memory, Graphics engines and Drives
appear below the cards, so there is one page to read instead of two overlapping
ones. Each figure is stated once: machine identity (model, OS, kernel, cores,
GPU, uptime) in the Machine panel, memory and swap totals in the Memory panel,
per-device capacity under Drives. A figure that a card already headlines is not
repeated in a panel below it, and no panel restates its own heading in a
caption. The layout is chosen to avoid empty space rather than to fill a grid: a
shortcut row (Applications, Terminal, Files, Storage) sits under the heading,
the metric cards wrap four per row and stretch to fill it, and the detail area is
a two-column stack (Machine beside Memory/Graphics/Drives) whose panels keep
their own height instead of being stretched to the tallest one.

The Machine panel lists its six facts in one column rather than two. Two columns
halved every value to about 89 px on a 1440 px screen while the panel was as tall
as Memory beside it, so the card was two thirds empty and five of the six values
were ellipsized. One column fills the height the panel already reserves and every
value reads whole. Between 820 and 1100 px the detail area is a single full-width
column, so the card is at its widest there and two lists do fit; the CPU model, the
one fact longer than half that width, wraps onto a second line instead of being
clipped. Between 701 and 819 px there is no spare height, so that band keeps the
two-list geometry it had and accepts the model's ellipsis rather than pushing the
page past one screen.

The Graphics panel is the narrowest column on the page, so its engine rows are
built to fit whatever width is left. Each row is a grid of `minmax(0, 1.3fr)`
name, `minmax(40px, 1fr)` bar and an `auto` percentage: no column has a fixed
floor, so nothing can be pushed past the panel edge, and a name longer than its
column ellipsizes with the full text in `title`. Below 1100 px the detail area
drops to two columns with Machine on its own full-width row, because three
columns left the Graphics panel about 180 px wide — narrow enough that the old
fixed columns overflowed the frame at 820 px and on phones.

## Security journey

There is no Security page. Security Levels, the rule editor, approvals, Auto
Detect and Credential Guard were removed on 2026-12-01; the navigation now has
Home, Apps, Services, Files, Terminal, Network, Storage, Permissions and
Settings. Permissions reports the firewall — status, default policies, logging
and the active rules — and never offers a control that is not enforced. An
unreadable firewall is reported as unreadable, never as inactive. The owner boundary is the
PAM sign-in dialog, the session cookie and WireGuard for remote access, described
in [SECURITY.md](SECURITY.md).

Settings carries only controls: appearance, link behaviour, refresh interval,
which Home cards are visible, home-screen install and the application registry.
A card that only repeated a figure shown elsewhere (the old `Integrations` rows
for dashboard data, WireGuard, Tailscale and applications) or that explained the
install model with no control (the old `Single-user install` card) is gone; the
same facts remain on the sidebar status line, the Network page and the registry
counter. Each figure appears once, and a panel never restates its own heading —
stated once here so later additions do not reintroduce a second copy.

Application cards carry Start, Stop and Restart for the systemd unit behind an
app. The controls exist only when the server resolved a unit for that entry, and
the server never takes a unit name from the browser: it matches the app against
the owner's registry, then against a unit list it read itself, then against the
port the app's URL listens on. Start is disabled while the unit is active and
Stop while it is not, so a click always changes something. A registry entry with
an empty `service` field still gets controls — `LiteLLM Gateway` lives in
`kiri-litellm-proxy.service`, which no name match would ever produce.

Do not reintroduce a security page, detection panel, audit browser or "scan"
dialog without enforcement to back it. A control that only reports reads as
protection the same-UID arrangement cannot provide, and the owner removed it for
that reason.

## Files and Storage

Shared file-manager component, distinct adapters and authorization, and two
presentations of the same data:

- **Files (NAS)** is an icon grid that keeps icons first and text short: a tile
  is the file name with a kind glyph, and the accessible name is the file name.
  It shows no capacity readout; Storage owns that. Search results add the full
  path and an Open folder action per tile. The toolbar (New folder, Upload,
  Download, Rename, Cut, Copy, Paste, Delete, Refresh) and the select-all and
  sort controls sit below the tiles so the grid is not crowded.

The chrome above the items is one bar, not four. Up, breadcrumbs, a Find
disclosure, a Tools disclosure (the path field and Go) and the view switch share
a single `.browser-bar`; the address field and the search field are closed until
the owner asks for them, and both stay real form controls with their own labels,
so typing a path and pressing Go still works. Search must not live inside a closed
disclosure: a control inside a collapsed `<details>` cannot be focused. Dropping
four rows to one is what let the grid move from eight columns to eleven at 1440 px
and stop leaving a 232 px empty column on the right. Android file managers set the
bar: the items own the screen, the controls come back on demand.

Files also carries the LAN switch. `Share on LAN` binds a second listener on the
private address (default port 8766, never the loopback port), adds one firewalled
rule scoped to the LAN subnet, and prints the URL next to the badge while it is
on. Sign-in is never bypassed: the LAN listener forwards the TCP stream to the
same origin server, so cookie, CSRF and origin checks all still apply. Turning it
off is immediate and total: the listener is joined (its socket is closed), every
connection the forwarder was carrying is shut down, and every `ufw` rule that
lets the port in is deleted and verified gone — a rule left over from an old
subnet is swept too, and none of that waits on the host still having a LAN
address. The badge changes from "Private · owner only" to "Private · sign-in
required on LAN", which is the promise the switch makes; while it says "owner
only" there is no socket to reach.
- **Storage** is the complete host file manager and it also opens on icons, not
  text: the same tile grid is the default surface, and a segmented Icons/List
  switch in the view toolbar swaps in a sortable paginated table for column work.
  The choice is remembered in `localStorage`, because a table is a working
  preference, not a one-off. The details column (Kind/Size/Modified/Path) belongs
  to the table only — the icon surface stays "icons first, little text". Storage
  additionally shows the total/used/free/available readout for the current
  directory, which Files deliberately does not. A row of place chips (Home, Temporary,
  System config, Variable data, Logs, Mounts, Removable, Services, Optional,
  Local installs, Runtime — only those the account can read) replaces the plain
  root, and a details column beside the table names the selected entry's kind,
  size, modification time and path.

The item area is its own scroll container. A folder with hundreds of entries
scrolls inside a box bounded by the viewport instead of lengthening the document:
the path, search row, toolbar, status and paging stay where they are, a phone does
not lose its place, and the scrollbar is thin and only fully visible on hover.
`overscroll-behavior: contain` keeps a scroll from carrying on into the page
behind it, and the box is keyboard-focusable so arrow keys and Page Down work
without a pointer. Controls above the box never wrap into a second row on a phone
— they scroll sideways — because every wrapped row is an item row the owner loses.

Storage must open somewhere readable. A hardened Debian host commonly grants
`--x` on `/` (search only, no listing), so a browser that always starts at the
root fails with `Permission denied` on the first paint even though every
sub-directory works. The server therefore reports the readable places and the
browser starts at the first one; a folder that still cannot be listed says so in
plain words ("This folder cannot be listed by your account (…). Choose a place
below instead.") instead of surfacing a raw errno, and the place chips stay
usable. Intermediate path components are traversed with `O_PATH`, which needs
only search permission.

Both support breadcrumbs, Up, selection counts, keyboard context menus, drag and
drop upload, cancelable uploads and the same confirmation dialogs. Paste shows
the destination and skips conflicts by default; a completed cut clears the
clipboard, a partial failure keeps failed items with per-item results. Never
show a corrupt partial file as complete.

Preview dialog: close returns focus to the selected row or tile; bounded text,
lazy images, video controls with no autoplay; unsupported formats offer Download.
Explain reserved space instead of four ambiguously labelled numbers. Network
errors, permission denied, vanished objects, quota/full disk and unsupported
operations have specific recoverable states. Empty directories offer New folder.

## Installable app and offline shell

The dashboard installs to a phone home screen and reopens without a network. The
manifest ships a standalone display, the four icons and Home/Files/Terminal
shortcuts. There is no Install card in Settings: it carried a paragraph and a
button that only appeared when the browser fired `beforeinstallprompt`, which
Chrome never does twice, so the everyday state was a card explaining why it could
not help. Installation is the browser's own menu, and `pwa.js` no longer calls
`preventDefault` on the prompt, so that menu path stays available. The service
worker precaches the shell, so a second visit transfers no interface bytes, while a
deploy is picked up automatically: the worker compares the served HTML with its
cached copy in the background and reloads the open page once when the build
changed. Owner data is never cached — every `/api/` request still reaches the
server, because a stale metric or file listing would be a lie.

The Terminal payload is not part of the boot shell. xterm.js is 488 KB raw and
only the Terminal route needs it, so `navigation.js` loads it on that route (and
on a direct `#/ssh` bookmark); every other page's first visit never downloads it.

Hidden tabs cost no device resources. Telemetry timers are cleared when the page
is hidden and restarted when it returns, the terminal buffers output instead of
parsing it in the background, and its blinking cursor animation pauses.

## Terminal

The Terminal page opens a real login shell in this dashboard, in this browser
session, as the owner account: the same POSIX permissions an SSH login has. The
route stays `ssh`. Opening the tab is the whole gesture: the page connects by
itself once the owner session is confirmed, with no "Open terminal" button and no
second step. The request is gated on `window.tsSessionReady` so an anonymous visit
sees "Sign in to open a shell" instead of a ticket request that would look like an
expired session. Exactly one ticket is minted per open (a re-entrancy guard plus a
single route listener), and Reconnect is the only explicit retry after a failure.
A single-use ticket minted by the authenticated page authorizes
one WebSocket upgrade, so the shell URL is never reusable and no owner proof
travels in a query string.

Mobile ergonomics follow the Termius/Blink pattern rather than a desktop
terminal squeezed onto a phone: a scrollable special-key strip (Esc, Tab, a
latched Ctrl, arrows, ^C/^D/^Z and shell punctuation) sits directly above the
keyboard with long-press repeat, Copy/Paste read the clipboard through explicit
buttons, Expand makes the terminal full-screen, and the session reconnects after
an unexpected close. Pinch or window resize re-fits the PTY. The header collapses
while typing on a narrow screen. Signing out closes the shell.

The shell is docked to `visualViewport`, not sized inside the page: a phone
keyboard covers the bottom of the screen, so anything pinned to the bottom of the
page is exactly what the keyboard hides. That happens differently per browser —
Safari leaves the layout viewport alone while Chrome shrinks it under
`interactive-widget=resizes-content` — so `terminal.js` treats the visible area
as the only truth: while the terminal's textarea has focus and the visible height
has dropped below the remembered resting height, the shell becomes
`position:fixed` between the visual viewport's top edge and the keyboard, with
`--ts-dock-top`/`--ts-dock-h` written from it, and the page underneath stops
scrolling so the dock cannot drift. That is the behaviour of this DSH page's own
composer on the same phone: the bottom of the interface rises with the keyboard.
The key row is the shell's last child, so it lands on the keyboard's top edge
with the terminal above it; `--ts-shell-h` still bounds the shell in flow, so the
keys win over the terminal on a very short screen instead of being pushed off
it. Undocking restores the page, which is why the dock is a class rather than a
rewritten layout. Keys shrink to 34 px on a phone (still above the 24 px WCAG
2.5.8 floor) because fourteen of them on one line would otherwise cost more
height than the output they serve, and a key press keeps the keyboard open by
refusing focus. The evidence is the browser contract at
`tests/e2e/ux.spec.mjs:587`, which reports a 480 px visual viewport (and a
matching `innerHeight`, the Chrome case) and asserts the shell is fixed, spans
the visible area, keeps at least nine terminal rows, and undocks again.

The cursor is a solid block that blinks once a second. Text is selectable with a
pointer drag on a desktop and with a long press on a touch screen: the press
selects the word under the finger, dragging after it extends the selection cell by
cell, a vibration acknowledges the latch, and a tap anywhere clears it. A floating
toolbar appears above the selection with Copy, Paste, All and Clear, sized for a
thumb (36 px) and pinned inside the panel so it never escapes the viewport when
the selection starts above the visible rows. Selection uses opaque colours
(`#3f6b2c` while focused) because a translucent wash over the dark background
reads as grey rather than as "selected".

The renderer's stylesheet is created by xterm at runtime, which `style-src 'self'`
blocks; `terminal.js` mirrors those sheets into `document.adoptedStyleSheets`,
which the policy does permit. Without that mirror the terminal still paints text,
but the cursor has no block at all, nothing blinks, ANSI colours collapse to the
default foreground, the font falls back to the UI sans-serif and a selection is
invisible. A browser contract asserts the cursor animation, a non-transparent
cursor colour, the monospace family and a non-transparent selection block, so the
mirror cannot silently regress.

Line editing deletes characters, not bytes. The PTY is opened with `IUTF8` in
`c_iflag`; `openpty()` hands back the default termios, which does not set it, and
without the flag the kernel's line discipline walks back a single byte per
Backspace. A Vietnamese word such as `tiếng` then loses half of its last
character and the line visibly tears — the buffer holds an invalid UTF-8
fragment, so the terminal renders a replacement glyph in the wrong cell. The flag
is set on the slave before `exec`, and a Rust test asserts `stty -a` reports
`iutf8` rather than `-iutf8` on a freshly spawned shell.

Vertical movement is continuous, and it is measured against the row that is
actually painted. Two separate defects were reported in sequence — first a light
up-and-down judder on a slow scroll, then, after the judder was removed, that the
view stepped a whole row at a time instead of gliding. They have one shared
cause and one shared fix.

xterm scrolls whole rows: `scrollToLine` moves an integer, and the row elements
are repainted one animation frame later. A `translateY` on the grid is what makes
sub-row motion possible, and the first attempt at it computed the offset from
`floor(position)`, the row the code **intended** to show. When a frame lands a
few milliseconds late those two disagree, so the offset was painted over rows
that were still one behind: the content stepped back a full row and snapped
forward again. That reversal is the judder. It survived every ordering of the two
writes (shift before the row change, shift from `term.onRender`, shift from a
deferred `requestAnimationFrame`, the negative remainder, a ceiling mapping, and
the renderer's own cell height instead of `clientHeight / rows`, which differ at
fractional device pixel ratios) — because the problem was never the ordering, it
was the anchor.

The offset is now measured against `buffer.viewportY`, the row currently painted,
and a `term.onRender` handler re-issues the row change until the viewport has
caught up before painting the remainder. A fraction outside one row paints no
offset at all rather than a lie. Measured from the DOM over 30 notches at device
pixel ratio 1, 1.25 and 2: zero reversals, every step exactly the 10 px the wheel
asked for, final offset `translateY(-6px)` on an 18 px row.

Resting on a fraction is the point, not a compromise. A terminal that snaps to a
whole row after the gesture stops has to move the content after the user has
already stopped, and when it rounds down it moves **backwards**; that was the
last remaining source of judder. The position the wheel or finger left is kept,
exactly like a native list, and the partial row at the edge is what a native list
shows too.

Wheel and drag are applied immediately, in the frame the event arrives, which is
what the Storage list does and what the owner asked the terminal to match. The
wheel is taken in the capture phase so xterm's own one-row handler cannot
compound it. A finger pans the buffer directly — `touch-action: none` on the
surface, because `pan-y` let the browser claim the gesture and the hidden
viewport absorbed it — and a flick keeps coasting for about 220 ms without
rounding its landing. A finger that stops before lifting is a placement, not a
flick, so releasing after a pause does not drift. A scroll this file did not start
(new output, `clear`, typing while scrolled back) drops any leftover offset
instead of moving the viewport.

The browser contract holds the result to what a slow scroll must do: over 30
equal notches the view never moves backwards, every painted step is the wheel's
own distance and strictly smaller than a row, and the total travel is the full
notch distance rather than a row per notch.

## Home fits one screen

Home is a dashboard, not a document: at 1440×900, 1280×800 and 390×844 the page
height equals the viewport and nothing needs a scroll. It owns the eight metric
cards (including Network) and the machine, memory, graphics
and drive panels that used to be the System page. Density is tuned per breakpoint
rather than by deleting information: on a phone the note under each reading is
suppressed (the number and the bar are the reading), the four shortcuts become a
single strip, and graphics and drives share a row. Nothing is hidden from a screen
reader — suppressed notes are still in the DOM.

## Acceptance

Test loading, empty, partial, success and failure states for each new journey.
Keyboard focus must enter/leave dialogs correctly, Escape cancels, async status uses
aria-live, names describe actions, mobile targets are usable, narrow screens do
not overflow. Respect reduced motion and preserve light theme. Do not persist owner
tokens or private file contents in localStorage. UI preferences may remain there.

Playwright assertions and screenshots are CI regression evidence. Human owner
acceptance of look/feel and real-device video support remains separately recorded.
