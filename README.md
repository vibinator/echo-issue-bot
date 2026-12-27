# Echo VR Issue Tracker (Discord bot)

Players report problems from a button panel. Known problems get an instant suggested fix (which they can deny), similar reports are grouped into one issue (typo tolerant), and developers manage priority, owner and status on a Trello-style board. Everything is buttons, menus and modals; the only slash command is `/setup`.

**One public message.** The only message the bot keeps in the channel is the control panel; everything you open from it is private (only you see it) and navigates in place with Back buttons. New issues post nothing in the channel: they are opened from **Known issues** (older issues keep their existing thread). Developer tools are under **⚙️ Settings**, where only developers see them. (The digest and new-issue alerts in the developer hub remain posts, as they are notifications.)

## Setup
1. Create an app at https://discord.com/developers/applications → **Bot** → copy the token. No privileged intents are needed.
2. Invite it with scopes `bot` + `applications.commands` and permissions: View Channels, Send Messages, Embed Links, Read Message History.
   `https://discord.com/oauth2/authorize?client_id=APP_ID&scope=bot+applications.commands&permissions=326417599488`
3. Configure with environment variables (see `.env.example`, or the `environment:` block of `docker-compose.yml`): `DISCORD_TOKEN`, `GUILD_ID`, `REPORTER_ROLE_ID`.
4. Start it with `docker compose up -d` (see **Docker** below), or build it yourself with `cargo build --release` and run `target/release/echo-issue-bot`. Data is kept in `data/`.
5. Run `/setup issues_channel:#issues dev_role:@Developers` (optional: `reporter_role`, `retention_days`). The control panel is posted in `issues_channel` (wherever you type the command); nothing else is ever posted there. Its **📚 Knowledge articles** button lets anyone browse the quick fixes (read-only); its counts show how many issues are new, seen, being fixed and closed.
6. Developers open **⚙️ Settings → 🛠️ Developer tools → Bot settings** on the panel for the developer hub channel (clear the menu to remove the hub again), matching sensitivity, stale-days, report cooldown and automatic merging.

## Reporting
**📝 Report a problem** opens one form (a Discord Modal): what went wrong, **what is affected** (Client, Servers, Backend, Website or Not sure), headset, version and up to 5 uploaded images/logs/videos. Links pasted into the description are taken out and stored as private attachments. If a known fix fits what the player wrote (`FIX_MIN` in `src/app.rs`), or it looks like a problem that was already fixed, they see that first with **Send my report** next to it; the report waits for 30 minutes and is not sent until they press it. **🔧 Install help** sends no report: it links to the install guides on echovrce.com (`INSTALL_GUIDES` in `src/index.js`). After filing, the server's own articles that match the report (and any article a developer linked to the issue) are shown under the confirmation as "might help while you wait" – built-in answers are not suggested again. Right after filing, the player is also asked **"Is it the same problem as one of these?"**: a menu of the issues most like theirs, in words or in meaning. Picking one shows it first; confirming moves their report there (and removes the duplicate). The report is saved before the question, so ignoring it loses nothing, and **My issues → Same as another issue** offers the full list later. Reports are only grouped *automatically* on words; meaning is only used to suggest. Install issues from older versions are never merged with bugs, and install how-to answers are not suggested for a bug report.

**Known issues** can be filtered by status and category and has a **🔎 Search** (every word must occur in the issue or its reports; if nothing has them all, the closest ones are shown).

**When an issue is marked Fixed**, the private message to its players asks **Is it fixed for you?** *Yes* is counted in the issue's history; *Still broken* opens a short form, reopens the issue and alerts the developers.
**Matching by meaning, not just words.** Players rarely word a problem the way the article does ("my hands stop moving" vs "controllers not tracking"). A small local sentence model (`mdbr-leaf-mt`, ~23 MB, CPU only; it needs about 25 MB of memory while awake and is unloaded after 10 idle minutes, results kept in `data/vectors.db`) compares what the player wrote with every article's title and symptom lines, and with the wording of any issue a developer linked to it. A meaning match is merged with the word matcher, so typos, exact error text and keywords keep working, and a weak match still shows nothing. It runs entirely on your server (text never leaves it); the first start downloads the model into `data/models` (keep `data/` on a volume), and until it is ready, or if it can't load, the bot matches by words exactly as before. Set `EMBEDDINGS=off` to disable it. On a small test (30 reworded reports) the right article came first 30 of 30 times, against 21 of 30 by words alone; real players are messier, so use **Test matching** in the articles menu to check your own.

**Screenshots are read for you (OCR).** When a player attaches a screenshot to a report, the bot reads the text in it – locally, with the program `tesseract`, so no outside service is needed for it – and, if it matches a known fix (built-in or one of your articles), privately sends the player that fix right after their confirmation. The text is stored with the attachment (developers see it under **View attachments**, it is never shown publicly) and is deleted with it; when an issue is fixed, error lines seen in its screenshots also feed the proposed article. It only runs, and only uses memory, while a screenshot is being read. The YAML and the Dockerfile install it. Set `OCR=off` to disable it. If it can't run, reporting is unaffected. Up to 4 images per report, 10 MB each.

**Attachments are private.** Uploaded files are copied to the bot's own folder (`data/evidence`, 10 MB each by default – `EVIDENCE_MAX_MB`; at most 15 per report; `EVIDENCE_MAX_TOTAL_MB` (default 5000) caps everything together; programs and scripts such as `.exe`/`.bat`/`.js` are refused; evidence files are **not** part of the database backups – back up `data/evidence` too) and are never posted in a channel or thread; links are stored as text. The public issue card shows only a count and who the **reporter** is (the person who sent the first report; others are counted as "+ N others"). Only the person who sent an attachment (**My issues → My attachments**, or **View attachments** on the issue) and developers can open it; the bot checks who is asking each time. Files are deleted with their report (withdraw, erase my data, retention). Very large videos should be pasted as links. Back up `data/evidence` along with the database if you want attachments in your backups.

## My issues (players)
📌 **My issues** lists everything you reported or follow, with a personal progress card (status, who is on it, fixed-in version, developer note, timeline); 🔴 marks issues that changed (a new status or note) since you last opened them. On any issue card the 🔔 **Follow** button turns into 🔕 **Unfollow** once you follow it, and is not shown on issues you reported (you already get their updates). From there: ✏️ **Edit report**, 📎 **Add evidence** (after either, the bot offers 🔄 **Recalculate match**, which re-checks which issue your edited report belongs to – it can move it or split it out), ↩️ **Make it a separate issue** (asks first: it also tells the developers the two are different problems), 🗑️ **Withdraw** (asks first) and 🔔/🔕 follow an issue.

## Developer menu (roles below)
**⚙️ Settings → 🛠️ Developer tools** on the panel opens a hidden menu (the button is only there for people who may use it): Board, Review duplicates, Knowledge articles, Settings, Digest, Export CSV, Back up now.
- **📌 Board** – a Trello-style board (sections New, Being fixed, then Fixed, Can't reproduce, Won't fix – each full width, separated by a line); ⏳ marks cards with no activity, 🙌 shows the owner, **My cards** filters to yours, the picker opens a card (with a Back button), **See everything in a section…** pages through every card in one section (the board shows the first 6 of each); a card is moved to another section by opening it and using its status menu (reporters are messaged when the status changes); **Refresh** redraws it (pressed on the live board, it redraws the board message itself). It is a private view by default. **Developer hub:** in ⚙️ Settings pick a developers-only channel (the same menu as alerts/digest). If the bot can't post there, nothing is saved and you are told which permissions it needs. The bot posts a **live board** there – one message that updates itself a few seconds after any change; its menus answer privately, so the board message is never overwritten. **Developer threads:** choosing the hub (⚙️ Settings, or `HUB_CHANNEL_ID` in `.env`) gives every New / Being fixed issue its own thread there – existing ones are created straight away, new ones automatically (nobody is notified; players are not in them). Threads are **locked**, so only people with *Manage Threads* (give your developers that in the hub) and the bot can write in them; the bot posts developer notes, status changes and new player activity (a new report, "I have this too", edits). Every new thread starts with the issue's **history** (all reports with who/when/platform/version, the developer note, owner and activity). **Developer menu → More tools… → 🧵 Process previous issues into threads** creates any missing thread, posts the history into threads that don't have it yet, and brings every existing thread up to date (current status and buttons; closed issues' threads archived) – the bot also does this by itself: each time it starts, every hour while an open issue is still missing its thread, and a few seconds after the hub's (or its category's) permissions or a role change, so threads that failed for a missing permission appear once it is granted (safe to press again; nobody is notified). If a thread can't be made, the hub gets one warning naming the missing permissions (the same cause is repeated at most once a day); a closed issue whose old thread the bot can no longer reach is mentioned once. Each thread's first message has **💬 Note to reporters** (saves a developer note and messages everyone who reported it) and **🔀 Same problem as another issue…** – threads are only combined when a developer merges issues that are the same problem (the merged-away thread points to the surviving one and is archived). Closing an issue archives its thread and reopening un-archives it. The bot needs *Create Public Threads*, *Send Messages in Threads* and *Manage Threads* in the hub. The hub is not hidden from players by the bot – set its permissions yourself.
- On each issue a developer sees two menus (status, priority), one row of buttons (🙌 assign to me, 💬 Send Response to Requester, 📎 attachments, 🧵 developer thread, Back) and a **More…** menu holding everything used less often. In full: status (Fixed asks for the fixed-in version), priority, 🙌 assign to me, ✏️ **Edit title / category** (titles come from the first sentence of the report – greetings like "Hi, hope someone can help" are skipped, but a developer can always reword it; the category menu is hidden on install issues), 💬 note, 🔀 merge (pick the issue to keep, then confirm – the confirmation says what moves, what disappears and who is messaged), 🗑️ remove a spam report (pick it, then confirm – it warns when the whole issue goes with it), 📜 history, 📚 **Make article** (turn a solved issue into a knowledge article).
- **📚 Knowledge articles** – add/edit/disable articles (how players describe it, optional exact error text, the answer, a link). **Results** shows how often each suggestion was shown, helped, denied, or still led to a report, and flags answers that mostly don't help (also listed in the weekly digest); **Test matching** previews what a sample report would get.
- 🔍 Review duplicates · 📊 Digest (posts to the developer hub) · 📤 Export CSV · 💾 Back up now · ⚙️ Bot settings.

## Roles
There are three roles. **Knowledge article editors** (optional: `/setup article_role:@Role`, or `ARTICLE_ROLE_ID`) can create, edit, enable/disable and delete knowledge articles, see how well they work and use Test matching – through **⚙️ Settings → 📚 Knowledge articles** – and use **Make knowledge article** on an issue. They get nothing else: no board, settings, export, status changes or attachments. **Developers** (the `dev_role` from `/setup`, or anyone with Manage Server) can do everything on the developer side: change an issue's status, priority and owner, add notes, merge, manage articles and use the Developer menu. `REPORTER_ROLE_ID` (optional) – only this role, plus developers, can send reports; leave it empty to let everyone report. Everyone can browse issues and manage their own reports.

## Automatic
New-issue alerts – posted inside the issue's developer thread when it has one, otherwise in the hub (pings the developer role only for crashes/high priority and reopened issues) · the Developer menu says how many issues need attention (not shown on the public panel) · weekly digest · hourly backup of everything (newest 168 kept) · report cooldown · regressions reopen Fixed issues · optional retention (`/setup retention_days:365` deletes closed issues with no activity for a year).

## Trello (optional)
Copies **game bugs** to a Trello board; **install issues are never sent**. It works on Trello's free plan and is off until all three settings below are filled in.

1. At https://trello.com/apps/admin press **New** and create an app in your workspace, then open **Trello Auth** and press **Generate a new API key**. That is `TRELLO_KEY`.
2. Open this address with your key in it, press **Allow**, and copy the token it shows. That is `TRELLO_TOKEN`. Keep it secret: it can read and change everything your Trello account can.
   `https://trello.com/1/authorize?expiration=never&scope=read,write&response_type=token&name=Echo%20issue%20bot&key=YOUR_KEY`
3. `TRELLO_BOARD_ID` is the code in the board's address (`trello.com/b/<this>/...`). Put all three in `.env` (or the YAML) and restart.

**What goes where.** New goes to **Discord Logged Bugs**, Being fixed to **Doing**, Fixed to **Done**; Can't reproduce and Won't fix archive the card. Other list names: `TRELLO_LIST_BUGS`, `TRELLO_LIST_DOING`, `TRELLO_LIST_DONE`. A card goes under its section card (such as "CLIENT BUGS") when there is one, and gets the Client, Servers, Backend or Website label the player picked (if they weren't sure: a first guess from the category). Bugs that were already closed are not added.

**From Trello back to Discord.** The bot looks at the board every minute. Moving a bug's card to **Done**, or ticking it complete, marks the issue Fixed; **Doing** marks it Being fixed; back to **Discord Logged Bugs** reopens it as New. **Archiving** the card of a bug that is New or Being fixed marks it Fixed as well, and the card stays in the archive: it only comes back, into **Discord Logged Bugs**, when the bug is reopened (a player says it is still broken or reports it again, or a developer reopens it), or when someone sends it back to the board by hand, which counts as a move to the list it lands in. It does what the buttons in Discord do, **including the messages to players**, so it waits until the card has stayed as it is for about 2 minutes. Other lists, archiving the card of a bug that is already closed, and deleting a card change nothing in Discord (a deleted card is not brought back). Cards that were archived before version 2.2 are left as they are, and archiving a whole *list* is not noticed. If both sides changed, Discord wins. Anyone who can edit the board can change a status this way, without the developer role. Set `TRELLO_TWO_WAY=off` to only copy from Discord to Trello.

**Renaming** a card renames the issue in Discord (nobody is messaged).

**Replying to players** (every card explains this at the top): write a comment on the card that starts with `!reply`, for example `!reply This is fixed in the next update`. Within about a minute the bot messages everyone who reported or follows the bug, shows the reply on the issue in Discord, and answers with a comment saying how many players got it. Up to 900 characters; each comment is sent once, and editing it later sends nothing. Other comments stay between developers.

**A reply belongs to the time it was written.** When a fixed issue is reopened, players no longer see the reply from before (developers still do, marked as old) until you write a new one.

**Players can answer.** That message has two buttons. **Reply** sends up to 500 characters back: it appears as a comment on the card, in the issue's developer thread and on the issue card (developers only). **It's solved – close it** marks the bug Fixed and moves the card to Done, but only for the only player who reported it; if others reported it too, it says *solved for me* and the bug stays open. Move the card back to **Discord Logged Bugs** to reopen a bug a player closed.

**Anyone who can comment on the board can do this.**

**If Trello stops working** (for example because the token was removed), the Developer menu says so after 5 minutes.

**Edits on Trello are kept.** Labels and notes changed on Trello stay as they are there. Cards added by hand are not linked to an issue. When an issue is merged away, withdrawn or erased, its card is deleted **with any comments on it**.

**What is sent:** the issue number, title, category, status (as the list the card is in), number of players affected, fixed version, how many players confirmed the fix, what players wrote with their headset and version (the first report and the 9 newest), and who logged it (the Discord username and user ID of whoever reported it first). **Images** players attach are put on the card too, under Attachments (`TRELLO_IMAGES=off` turns that off; images from before version 2.1 are not sent). Developer notes, links and other files are not. When a player erases or withdraws a report, the card is replaced by a new one, because Trello keeps old text in a card's history: list, labels and your own notes in the description are carried over, **comments on it are lost**. Everyone who can see the board can read this, so **keep the board private**. If the bot is in several servers, set `TRELLO_GUILD_ID` to the one to copy.

## Docker (QNAP Container Station etc.)
`docker-compose.yml` needs nothing but itself: it takes a plain Debian image, downloads the newest release of the bot, checks its checksum and starts it. Change the data folder and the settings to yours. `Dockerfile` builds an image from this folder instead. If the container can't resolve `discord.com`, add `dns: [1.1.1.1, 8.8.8.8]` or `network_mode: host`.

**Coming from version 1 (Node.js)?** Keep the same data folder. The database, attachments, backups, settings and the panel are used as they are. Version 1 is in the history up to commit `41478a3`. To go back to it, use its YAML with the same folder, `refs/heads/main` in the download address replaced by `41478a356e23df3932ff48d8519441a51700d6d4`, and `AUTO_UPDATE: "off"`.

## If something gets deleted
Everything (issues, reports, evidence links, knowledge articles, settings, the panel/thread ids) lives in **one database file**: `data/issues.db`. The container and the bot account hold nothing, so:

| What was deleted | What happens |
|---|---|
| The container / application | Recreate it with the same YAML; it reuses the database in the mounted data folder. Nothing is lost and `/setup` isn't even needed. |
| The bot (kicked, or re-invited / a new bot application with a new token) | Settings and issues are keyed by server, so they are kept. Run `/setup` again: it keeps every saved setting, takes a safety backup first, replaces the panel, and tells you how much existing data it found. Cards the old bot account wrote can't be edited by the new one, so it posts a fresh card **inside each issue's existing thread** (no duplicate threads). |
| The panel message | Run `/setup` again. |
| The data folder (database) | If a backup survives, the bot **restores the newest one automatically on start** and logs it. Keep backups somewhere separate (below). |

**Keep backups separate from the database.** Set `BACKUP_DIR` to a folder on a different share (ideally another disk) and mount it, e.g. in the YAML:
```yaml
    volumes:
      - /share/Container/echo-issue-bot/data:/app/data
      - /share/Backups/echo-issue-bot:/app/backups      # a different share
    environment:
      BACKUP_DIR: "/app/backups"
```
A backup is made every hour (newest 168 kept), whenever a developer presses **Back up now**, and before every `/setup`. To restore a specific backup by hand: stop the container, copy that `.db` file over `data/issues.db`, start it again.

## Privacy, terms and Discord's rules
- **⚙️ Settings** on the panel holds **🔒 Data & privacy**, **📜 Terms of use**, **Delete my data** and the switch for update messages. Full texts: [PRIVACY.md](PRIVACY.md) and [TERMS.md](TERMS.md) – **fill in the contact lines and check they match how you run the bot**. Put their public URLs in the Developer Portal (General Information → Terms of Service URL / Privacy Policy URL); `PRIVACY_URL` / `TERMS_URL` override the in-bot links.
- Users can **erase their data** themselves (Settings → Delete my data): reports, uploaded evidence, follows and settings are removed; if theirs is the only report on an issue developers already worked on, the issue stays with the details removed. They can also withdraw single reports and turn DMs off.
- DMs are sent only about issues the user reported or follows, never advertising, and can be switched off. Every DM names the server and links back to the control panel, where **My issues** has the details and the off switch.
- The bot uses no privileged intents and doesn't read general messages. Data is not sold, shared, or used to train AI.
- Keep the bot token secret (rotate it if it was ever pasted anywhere), restrict who can see the issue channel/CSV exports, and tell Discord and affected users about any breach.
- These documents are templates, not legal advice. Re-check Discord's current [Developer Terms](https://discord.com/developers/docs/policies-and-agreements/developer-terms-of-service) and [Developer Policy](https://discord.com/developers/docs/policies-and-agreements/developer-policy) before relying on them, especially if the bot is added to many servers.

## Speed and reliability
- **Acknowledge first.** Anything that talks to Discord several times (changing a status, merging, withdrawing, `/setup`, viewing attachments…) answers Discord immediately and does its work afterwards, so a slow network or a busy NAS can't run out Discord's 3-second window.
- **Threads follow after the answer.** Changing a status or sending a report shows its result first; the developer thread gets its messages, new name and archiving right after that. Discord allows only a few renames per thread every 10 minutes: an extra one is tried again when Discord allows it, with the newest status, and nothing waits for it.
- **A failed click never stops the bot.** If Discord rejects a reply (for example "Unknown interaction" because it was answered too late), the error is logged with its reason, the person is told when that is still possible, and the bot carries on.
- **Small.** One program without Node.js. With 300 issues and the language model awake it uses about 40 MB of memory, and next to no processor time while nobody uses it. Set `DB_WAL=0` if the data folder is on a network share (SMB/NFS).
- **The meaning model runs on its own thread**, on one CPU core (`src/model.rs`), so it never holds up a button.

## How the matching works
Used for the "is it one of these?" menu, for grouping similar reports, and for the duplicate review. No AI service – plain word comparison that runs on your own server:
- **Typos** are fixed against a vocabulary of Echo VR terms (`src/similarity.rs`: EchoXR, nEVR, Quest, SteamVR, Proton, haptics…) and against words already used in existing issues, while ordinary words like "patch" or "beta" are left alone.
- **Everyday phrasing** is understood: "won't start", "doesn't work", "black screen", "log in / sign in", "went away", "not moving", "game files", "steam vr", "cuts out / drops out", plus word endings (connect / connecting / connection) and synonym groups (crash, freeze, quits, closes; lag, ping, rubber banding…).
- **Platform-aware**: someone who mentions Quest isn't pointed at the PC guide first, and vice versa.
- **Learns from reactions**: an answer that often gets "That fixed it!" ranks a little higher, one that keeps getting "That's not my problem" a little lower (after 5 views, never by more than 20%).
- Measured on sample player sentences (typos and loose wording, plus look-alike problems that have no answer): the original matcher found the right answer first 40–63% of the time; this one does 70–100% depending on how loosely the sentences are worded, with almost no wrong suggestions. A match only re-orders the menu, so a wrong guess never blocks anyone. Add words or phrases to `src/similarity.rs` and `PHRASES` in `src/similarity.rs` as you see what players really write.

## Known-problem answers
`src/kb.rs` (built-in, typo tolerant; vocabulary in `src/similarity.rs`) – edit them as the community tooling changes, or add per-server articles from the panel.

## Tests
`cargo build --features testing`, then `node tests/e2e.js` and `node tests/trello.test.js` (Node.js 24 is only needed for the tests). They start the real program against a pretend Discord and a pretend Trello that enforce the real rules (answer within 3 seconds, one first reply, edit only after acknowledging), walk through every journey, and then press every button and menu option as an outsider, a player, an article editor and a developer. `node tests/start.mjs <program>` checks a finished program from logging in to stopping. GitHub runs all of them on Debian 12 for every change.

**A new version:** change `version` in `Cargo.toml`, commit, and push a tag with the same number (`v2.0.1`). GitHub runs the tests, builds the program for x86_64 and ARM and publishes the release.


**Weekly reminders.** Once a week each developer who owns issues that have gone quiet (nothing for the *stale days* in Settings, default 7) gets a private message listing them. Anyone who turned off the bot's messages under **Settings** is left alone. The first week after an update only starts the clock.

**Starter articles.** A few fast-changing answers (for example a known bug with no ETA) are added to each server's own knowledge articles once, so you can edit, switch off or delete them from the panel; a deleted one is never re-added. They live in `src/kb.rs`.

## Safety limits & self-update (reference)

| Setting | Default | What it does |
|---|---|---|
| `EVIDENCE_MAX_MB` | 10 | Largest single upload (what Discord can send back in one message). |
| `EVIDENCE_MAX_TOTAL_MB` | 5000 | All stored evidence together; new uploads are refused beyond it. |
| `ROLE_PING_GAP_MIN` | 10 | The developer role is pinged for urgent issues at most once per this many minutes per server. |
| `DM_GAP_MS` | 150 | Pause between status DMs so a big issue doesn't send hundreds of DMs back to back. |
| `EMBEDDINGS` | on | `off` turns off meaning-based matching (word matching only). |
| `EMBED_MIN` | 0.42 | How close in meaning (0–1) an article must be to be suggested. Higher = fewer, surer suggestions. |
| `AUTO_UPDATE` | off | `on` installs new releases from GitHub (looks every 10 minutes and restarts when nobody is using the bot). A download is checked against its checksum and has to run in a short test before it replaces the program. A version that fails to log in twice is taken back by itself and never tried again. |

Only reactions from different people count towards an answer's stats (one count per person, per answer, per hour).
