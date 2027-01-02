# Review links

**File ▸ Submit for Review…** (`review.share`) renders a sequence for the web and gives a private
link. Reviewers open it on a phone or a computer, watch, and leave comments at exact frames. Each
comment becomes a marker on the sequence in the running app, with no reload. It is self-hosted:
the video and the comments stay on this machine.

**File ▸ Resubmit for Review…** (`review.resubmit`) puts an updated version of the same sequence
on the link it already has, with its comments. A new version in a sequence of its own is submitted
instead, and gets a new link with no comments.

## How it works

```
FilmCraft app ── review.share ──► renders low/small/hd.mp4, writes share.json
     ▲                                     │
     │ review.sync (markers, one           ▼
     │ undo step per comment)     review server (filmcraft --review-server <data>/Review)
     │                                     │  serves the page, the files (HTTP Range) and comments
     └──── Review/notify ◄──── events.jsonl (append, fsync) ◄──── reviewers' browsers
```

- **The server is its own process** (the same executable, in its own process group). It keeps
  taking comments after FilmCraft quits and, unless a phone is paired, exits 15 minutes after the last live link
  ends. It only appends to `events.jsonl` and touches `Review/notify` (the app appends to the log
  too: what `review.markDone` and `review.resubmit` do to a comment); it never opens a project and
  never exposes or proxies the control channel.
- **The app applies comments.** A file watcher on `Review/notify` wakes the UI, which runs
  `review.sync`: every event not yet in the share's ledger (`applied.json`) is applied to the open
  project as one undo step (`Review Comment from <name>`), so the project becomes dirty, auto-save
  covers it, and the marker can be undone. Undoing it does not bring it back: the event stays in the
  ledger.
- **Comments wait for their project.** A comment for a project that is not open, or whose
  sequence is gone, stays on disk and is applied when that project opens.
- **Marker format.** Name: `<reviewer>: <first six words>…`; comment: the full text; colour:
  red (not done), or green with a `✓` in front of the name (done); kind: Comment; author: the reviewer; web link: `<link>#c=<comment id>`. Edits and
  deletes from the reviewer find the marker by that link.

## Notes: done or not done

A comment is a note that is done or not done. Anyone with the link can tick it on the page (and
untick it), FilmCraft has the same tick in the Markers panel and in a marker's menu, and an agent
uses `review.markDone`. All three write to the comment log, so they agree: the page shows the tick
and who made it, and the marker is red until the note is done and green after. The scrub bar's
ticks have the same two colours. Notes marked one after another are one undo step in the project.

Comment markers placed by hand on a sequence are notes too: they start red and `review.markDone`
takes them by marker id. They are not on the review page.

## Resubmitting

`review.resubmit` renders into the share that the sequence's newest link uses. The link, the
comments and which of them are done stay. The link keeps showing the cut it has until every file of
the new one is rendered; then `share.json` gets the new `revision` and the old files go. A failed
render leaves the old cut. A page open meanwhile offers the new cut as a button, and loads it when
tapped. Each comment moves to where its marker is in the new cut (a `move` event), so notes follow
trims when markers ripple; one whose marker is gone keeps its frame, inside the new length.

## The phone app

FilmCraft Review is an iPhone app of its own (a separate repository). A paired phone lists every
live review, gets a notification when a cut is ready and when someone else first comments on it,
downloads the video and drops the one it replaces.

- **Pairing.** File ▸ Pair a Phone for Review… (`review.pairPhone`) copies a link that works once,
  for a day. Opened on the phone it hands the app a code, which the server swaps for a key of the
  phone's own. `review.phones` lists the phones; `review.removePhone` ends one at once.
- **What it can ask for.** `/app/reviews` (the live reviews, their folders, files and sizes, and which
  of them is the current version), `/app/push` (where to send its notifications), `/app/unseen` (the
  reviews not opened on it yet), `/app/unpair` and `/app/feedback` (below), each with its key as a bearer token. Video and comments go through the share's own link.
- **Versions.** Titles that differ only in a trailing `v<n>`, in one project, are versions of one
  edit. The highest that is complete is `current`; phones keep only that one.
- **Folders.** The app shows reviews in folders, as deep as needed (`Car Thoughts/Day 05/Long Form`).
  `folders.json` in the review folder maps a share id to its folder: `{"<share id>": "<name>/<name>"}`.
  The agent or script that submits writes it, before `share.json`, holding a lock on `folders.lock`;
  the server reads it for each `/app/reviews`. A cut that isn't in it goes where the newest filed
  version of the same edit is, else it is listed outside the folders. A folder without reviews isn't shown.
- **Notifications.** The server looks at its folder every 3 seconds and announces each complete
  cut once (a share id and its revision), however it got there, so a script that writes a share
  itself works too: `share.json` has to come last, after the files. The text is the share's
  `message`, or how many notes are done. A cut older than 12 hours is not announced, a failed
  send is tried again after a minute, and a phone Apple no longer knows loses its address.
- **The number on the app's icon.** The phone counts the reviews it hasn't opened and tells the server
  which they are. A notification for a cut carries the number with that cut in it, so it is right
  while the app is closed too. Comments don't count.
- **Comments.** The first comment somebody else makes on a review is announced too, with its text.
  That is the only one for that link: later comments, by anyone, and those on an updated cut stay
  quiet; a new version has a link of its own. The phones belong to this Mac's owner, so a comment
  signed with the first or full name of the macOS account is not announced.
- **Apple's key.** Notifications need an APNs key for the app's bundle id, in the Keychain item
  `FilmCraft Review notifications key`: base64 of `{"keyId", "teamId", "topic", "p8"}`. Without it
  the app works, but only finds new cuts when it is opened. The request goes out through the
  system's `curl` (Apple wants HTTP/2), which gets the token on standard input.
- **At home.** `/app/reviews` also gives the LAN address, so the phone downloads straight from
  this machine. First it asks `/app/home/<phone id>/<nonce>` there: the answer is a hash over the
  phone's key hash and the nonce, so a machine on another network with the same address can't give
  it. The server never answers that question through the tunnel, so it can't be passed on either.

### Feedback on the phone app

The app has a flag at the edge of every screen, to report what is wrong with the app itself (notes on
a cut are something else). `/app/feedback` takes those reports, lists them and lets the person answer,
confirm or reopen one. The format and the rules are the feedback contract every app here shares
(`references/contract.md` in the `feedback-system` skill); its checker runs against this server.

- **Where they are.** `~/Library/Application Support/feedback/filmcraft-review/` on a Mac, a folder per
  report with `report.json` and its picture, so the `feedback` command lists them beside other apps'.
  Elsewhere, `feedback/filmcraft-review/` under the review folder. `FEEDBACK_HOME` overrides the first part.
- **Who.** Only a paired phone. The key says which phone; the name typed in the app comes in
  `X-Person`, percent-encoded. A phone can reply, confirm, reopen and delete; claiming and finishing is done on
  this machine, in the folder. Deleting removes the words and the picture and keeps the number taken.
- **Size.** A report may be 3.5 MB, for its picture. Every other request keeps the small limit, and
  the key is checked before the body is read.
- **Private.** Keys, emails and phone numbers are taken out of errors, routes and what the app adds by
  itself. What the person typed stays as typed.

## Files

Under `<data dir>/Review/` (folders 0700, files 0600):

| Path | What |
|---|---|
| `config.json` | `port` (8787), `bind` (`lan` or `local`), `publicBaseUrl`, `expireDays` (30), `tailscaleSocket` |
| `server.json`, `server.log` | the running server's pid and port; its log |
| `notify` | rewritten by the server after each comment, watched by the app |
| `phones.json`, `pairing.json` | the paired phones (keys only as SHA-256 hashes); the open pairing code |
| `phones.lock` | held while FilmCraft or the server changes the two files above |
| `announced.json` | the last revision of each share the phones were told about |
| `commented.json` | the shares whose first comment the phones were told about |
| `shares/<id>/share.json` | the share: token, project path, sequence id, frame rate, start timecode, range, expiry, revoked |
| `shares/<id>/events.jsonl` | the comment log (append-only, fsync before the reply) |
| `shares/<id>/applied.json` | ids of the events this machine's app has applied |
| `shares/<id>/media/low.mp4`, `small.mp4`, `hd.mp4` | the renders (`*.partial.mp4` while encoding, `*.r<n>.mp4` for resubmission n) |

## Commands

| Command | Params | Does |
|---|---|---|
| `review.share` | `{"sequence"?, "range": "entire"\|"inOut", "expiresDays"?, "message"?}` | render, start the server, return `{link, share, …}` and copy the link |
| `review.resubmit` | `{"sequence"? \| "share"?, "range"?, "expiresDays"?, "message"?}` | render again onto the link it has; comments stay. `review.list` shows the new `revision` once it is up |
| `review.notes` | `{"sequence"? \| "share"? \| "project": true, "status": "all"\|"open"\|"done"}` | the notes and which are done, with the ids to mark them by |
| `review.markDone` | `{"note" \| "notes" \| "marker" \| "markers", "sequence"?, "done": true, "by"?}` | mark notes done (`done: false`: not done); all ids are checked before any is marked |
| `review.list` | `{"all": false}` | shares of the open project (`all`: every share) |
| `review.revoke` | `{"share"}` | the link stops working at once |
| `review.pairPhone` | `{}` | a one-time link that pairs the iPhone app; copies it |
| `review.phones` | `{}` | the paired phones, when each was last seen, and whether it gets notifications |
| `review.removePhone` | `{"phone"}` | the phone's key stops working at once |
| `review.sync` | `{}` | apply waiting comments now (the app also does this by itself) |
| `review.config` | `{"port", "bind", "publicBaseUrl", "expireDays"}` | settings; returns `linkBase` |
| `review.funnel` | `{"socket"?, "use"?}` | Tailscale Funnel status and the steps still to do (read-only); `use: true` points links at the Funnel address |

The project must be saved first (comments are matched to it by path).

## Delivery

Four progressive H.264/AAC MP4 files with the movie header first (faststart), served with HTTP
Range and cached as immutable (the address carries the revision, and an older one's is gone), written by one export: the
largest is rendered, on the GPU where it can be (Export ▸ GPU rendering: Auto, whatever the last
export used), and the smaller ones are scaled from the same frames, so the link plays when all are
done: **low** (fits 640×360, about 0.5 Mb/s, for a weak phone
signal), **small** (fits 960×540, about 1.4 Mb/s), **mid** (fits 1920×1080, about 3 Mb/s, for phones and
ordinary connections) and **hd** (the same size at about 6 Mb/s). Links made before `low` or `mid`
existed work with the files they have.

Sound and picture must sit next to each other in the file. A file with all its sound at the end
makes the browser jump between two places the whole time, and stalls every few seconds however fast
the connection is.

Through a tunnel on this Mac, files leave at 12 Mb/s at most, all viewers together. A tunnel's relay
takes more than it can pass on and queues it, and every jump then waits seconds behind that queue.
On the home network nothing is held back.

The page starts with the file the screen and the connection can carry:
- the reviewer's own choice from the quality chip, when they have made one;
- the lightest on Save-Data;
- with a measured speed (how fast the page's own script arrived), the largest file that fits with
  headroom, phones stopping at mid;
- otherwise the lightest on a 2G link, 540p on cellular, mid on phones and the largest elsewhere.

A picked quality is never lowered by the page. A picked HD is remembered for later visits; a lighter
one is for that visit.

While playing it watches whether the picture moves. Frozen time adds up (one long freeze, or the
many short ones of a file the link cannot quite carry): a spinner after 0.7 s, and after about
5 s a lighter file at the same frame, unless the video has been arriving faster than it plays (then
one wobble is waited out). Fetching after a jump is not a freeze. How fast the video arrives also
brings the larger file back: at the next jump, or while playing when there is plenty to spare, and
no sooner than 20 s after a step down (doubling each time). On the lightest file it keeps loading,
says so over the picture, and asks again once nothing has arrived for a while; a network error is
retried with back-off (2 s doubling to 30 s), then on a lighter file. Coming back online or back
to the tab retries at once. A comment posted with no connection is kept on the device, shown as
waiting, and sent when the connection returns; the server answers a repeat of the same comment
from the same device with the one it already saved. HLS is not used: it needs a script player on
every browser but Safari. Its cost: a long video's index (about 370 KB for 20 minutes) must
arrive before the first frame.

## Exact frames

The page works in frames of the rendered file. The app maps file frame `f` to sequence time
`range start + rate.tick_of(f)` with the sequence's own rational rate (23.976, 29.97 drop-frame and
59.94 are exact). The page shows the sequence's own timecode (Start Time plus the range offset,
`;` for drop-frame), seeks to the middle of a frame so a decoder's rounding cannot land on its
neighbour, and has one-frame steps. See `crates/review/src/timing.rs`.

## Security

- One unguessable 256-bit token per link (`/r/<64 hex>/`), compared in constant time. A link can
  expire (`expiresDays`) and be revoked (`review.revoke`); the server serves only that share's
  files and comments.
- Reviewer text is cleaned (control and bidi-override characters removed, 60 / 2000 characters)
  and escaped in the page; the page script sets it as text only.
- Bodies are capped at 8 KB and headers at 16 KB, requests have deadlines, connections are capped
  (96, 16 per address; 64 live streams, 6 per address), and writes are rate limited per address.
- A device secret, kept in the reviewer's browser, is stored only as a SHA-256 hash: only the
  device that wrote a comment can edit or delete it.
- A paired phone can list every live review, so its key is worth more than one link: 256 bits,
  stored here only as a SHA-256 hash and on the phone in its Keychain. The pairing code is 128 bits,
  works once and ends after a day.
- Strict headers: a CSP whose only inline script is the bootstrap line, allowed by its hash;
  `no-referrer`, `nosniff`, `DENY` framing, `noindex`.

### Reaching people off the network

The server binds the LAN by default (`bind: "local"` keeps it on this machine). Links use
`http://<LAN address>:<port>` unless `publicBaseUrl` is set. To share beyond the network, put a
tunnel you run yourself in front of the port (for example Tailscale Funnel or Cloudflare Tunnel)
and set `publicBaseUrl` to its address. FilmCraft does not open ports or set up tunnels. Behind a
tunnel on this machine the server takes the client address from `X-Forwarded-For` /
`CF-Connecting-IP` for rate limits, and only when the connection comes from loopback.

**Tailscale Funnel.** `review.funnel` reads `tailscale status --json` and
`tailscale funnel status --json` (nothing else: it never signs in, turns Funnel on or changes the
tailnet) and returns the state, this machine's `*.ts.net` name, whether the tailnet allows Funnel
and HTTPS certificates, which public port (if any) forwards to the review server, and `steps`:
the commands still to run, in order. A typical first run:

1. Sign in to Tailscale and, in the admin console, turn on MagicDNS and HTTPS Certificates and
   give the machine the `funnel` node attribute.
2. `tailscale funnel --bg <port>` (or `--https=8443` / `--https=10000` when 443 is taken).
3. `review.funnel {"use": true}`: links now start `https://<machine>.<tailnet>.ts.net[:port]`.

`socket` points the command at a tailscaled that runs on its own socket
(`tailscale --socket=<path>`). The reply's `stop` is the command that turns that Funnel port off.

## The page

The server renders a page that works with no script: the browser's own player, the comment list,
and a form with a typed timecode. The scripted page (`apps/filmcraft-review-web`, Rust compiled to
wasm with `wasm-bindgen` and `web-sys`) adds its own transport under the video, so nothing covers
the picture: the scrub bar (a tick per comment, the buffered stretch drawn lighter) with full
screen beside it and the sequence timecode under it, then a thumb-sized play row (play in the
middle, a one-frame step each side, the five-second skips at the ends; 56 px targets 12 px apart).
Keys: Space or K play, J and L skip five seconds, arrows step frames. The controls take their state
from the video, not from the tap: a step or jump made before the video has loaded, during a seek
or during a file switch is kept and applied; dragging the bar moves the playhead at once, seeks
one request at a time and plays on afterwards if it was playing; play on the last frame starts
over; a refused play is said over the picture. Also tap-to-seek, live comments (server-sent events), the name asked once per
device, and editing and deleting your own comments. The scripted page fits the visible screen: the
video stays at the top and only the comment list scrolls. Typing on a touch screen switches the
page to normal flow, as tall as the screen was before the keyboard, ending with the picture, a
small timecode and the comment bar; iOS scrolls the focused field onto the keyboard itself. (iOS 26
reports wrong viewport sizes while the keyboard is up, so a layout sized from them floats above the
keyboard or jumps.) The comment time shows under the picture, not beside the text box. Opening the
link with `?debug` shows the viewport numbers, for diagnosing a phone. Wide screens and
phones on their side put the comments beside the video. That choice comes from the page's size
before the keyboard came up: on iOS the keyboard can shrink the page itself, and a portrait phone
would otherwise read as one on its side. In the upright page the picture with its transport
and the comments share one scroller, and the picture block sticks to its top. An upright (or
square) video is capped so a line of comments shows, and as the comments scroll it gives its
height to them pixel for pixel, down to about a quarter of the screen; scrolled back to the top
it is full size again. A wide video keeps its size. The comments' place in the scroller does not
change while the picture shrinks, so they follow the finger at its own speed. Edit opens your comment in place: the whole text in a
box that grows with it, the cursor at the end, Cancel and Save above it (Enter saves, Shift+Enter
adds a line, Escape cancels). While it is open the composer steps aside so the box fits above the
keyboard, and comments arriving meanwhile wait until it closes. While the keyboard is up a button acts when the
finger lifts off it: waiting for the browser's click would mean waiting for the keyboard to close,
which moves the button, and the first tap would be lost.

```sh
cargo xtask review-web                                  # → target/review-web
FILMCRAFT_REVIEW_WEB_DIR=$PWD/target/review-web cargo build -p filmcraft
```

`FILMCRAFT_REVIEW_WEB_DIR` is an optional build input, like `CRAFT_FONTS_DIR`: the review server
embeds `review_web.js` (wasm-bindgen's generated glue) and `review_web_bg.wasm` from it. Unset,
or missing either, the server serves the no-script page.

**The one line of JavaScript.** A browser cannot start a wasm module without a script call, so the
page carries exactly one inline line,
`import init from "/assets/review_web.js?v=…"; init({ module_or_path: "/assets/review_web_bg.wasm?v=…" });`
(`page::boot_script`). Both URLs carry the file's own version, so a browser never pairs a cached
older module with a newer page. It is a reviewed exception to "no handwritten JavaScript in native Craft
apps" (decided for this feature); everything else on the page is Rust or generated glue. The
page's Content-Security-Policy allows that line by its SHA-256 hash, so no other inline script can
run.

## Testing

- `cargo test -p filmcraft-review`: frame mapping at broadcast rates, drop-frame timecode, typed
  timecode, tokens, the store, the comment fold, HTTP parsing (with a bit-flip fuzz), ranges, the
  server end to end (only a live token opens a share, a comment is on disk before the reply,
  hostile comments, rate limits, edit and delete by the writing device only, done and not done by
  anyone with the link, a resubmitted cut with the old comments, one server per port), pairing and
  what only a paired phone may see, versions of one edit, and notifications (each cut once, one for the comments on a share, retries,
  the signed token) against a stand-in for Apple.
- `cargo test -p filmcraft-engine review_tests`: a comment becomes one undoable marker at its exact
  tick; comments wait for their project; edits and deletes follow; hostile frames and missing
  sequences; notes marked done from the app or the page and their markers; a resubmit keeping the
  link, the comments and what is done; `review.share` renders faststart files and copies the link; `review.config`
  validation.
- `cargo test -p filmcraft-review-web`: the page's decisions (rendition choice, stepping, scrub
  mapping, live event folding, stored values, the page's box around the on-screen keyboard).
