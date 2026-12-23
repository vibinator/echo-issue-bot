# Privacy Policy – Echo VR Issue Tracker (Discord bot)

_Last updated: 2026-12-23. This is a template written for a community-run bot; the person or team running the bot is the "operator" and should replace the contact details below and check it matches how they run the bot. It is not legal advice._

## Who is responsible
The bot is run by the operator of the Discord server it is installed in (the "server"). Contact the operator through the server's developers/moderators, or at: **[add an email or contact link here]**. The bot is community software. It is not made, run or endorsed by Discord.

## What the bot stores
Per server, in a database on the operator's own hardware:

| Data | Why |
|---|---|
| Your Discord **user ID** | to attribute reports, show you your own reports, and DM you about them |
| What you submit: description, headset/platform, last update / version number | to understand, group and fix the problem |
| **Links** you add and **files** you upload (screenshots, logs, video) | as evidence. Files are copied into a private folder on the operator's server (not posted in any channel or thread); links are stored as text. Files are limited in size (10 MB each by default, 15 per report), and programs/scripts are not accepted |
| **Answers** you send with the buttons in the bot's private messages | so the developers can read them. Only developers see them (and their Trello board, if that is on). Deleted with your data |
| Timestamps; whether a report was edited | to show history |
| Issues you **follow** | to DM you when they change |
| Your **DM preference** | so you can turn DMs off |
| Your **display name in this server** | shown on issue cards instead of a numeric ID. Saved only when you send a report or take an issue as a developer (not when you just browse), per server, and deleted with your data |
| Your Discord **username** | only if Trello is on (see below) and you were the first to report a game bug: to show developers who logged it. Deleted with your data |
| Each issue's status history and which developer made changes | to show progress and for developer coordination |

The bot does **not** read general messages in the server. It only receives the forms, buttons and menus people use and the `/setup` command. It does not request any privileged Discord intents.

## How the data is used
Only to run the issue tracker: group similar reports (word-similarity run locally), suggest known fixes, show developers a board and weekly summary, show you the progress of your reports, and **send you a direct message when an issue you reported or follow changes status or gets a developer note**. You can turn those DMs off (Settings → Turn update messages off). The bot sends no advertising and no unrelated messages.

The data is **not sold, used for advertising, or used to train AI models**, and is not shared with third parties except as described next. No third-party analytics are used.

**Trello (only if the operator turned it on).** Game bugs, but not install issues, are copied to the developers' board on Trello, a service run by Atlassian: the issue's number, **title (taken from the first report's text)**, status, category, number of players affected, fixed version, **what players wrote in their reports with their headset and version** (the first report and the newest ones), **answers you send to the developers' messages**, and the **Discord username and user ID of whoever reported it first**. Other reporters are not named. **Images you attach to a report are put on its card as well** (unless the operator turned that off, and not images sent before version 2.1 of the bot). Other files and links are not sent, only how many there are. Anyone who can see that board can see this. When you use **Delete my data**, every card that ever held your words or your name is deleted, normally within a few minutes, and replaced by one without them. Withdrawing a report does the same for that issue's card. If you *edit* a report, or it is moved to another issue, Trello can keep the earlier text in the card's history until you do one of those. Your images move along with the report.

## Who can see it
- Anyone in the server who opens **Known issues** from the control panel can see an issue's title (taken from the first line of the first report), the text of each report, your name, and *how many* attachments it has.
- **Your attachments and links are shown only to you and to developers** (images also on the developers' Trello board, if that is on). (Each reporter can open only the files they sent themselves.) The bot checks who is asking every time someone opens them.
- Developers (the developer role, and members with Manage Server) can also see the history, and can export reports **including user IDs** as CSV.
- The operator can access the database and its backups.

## Backups and retention
The database is backed up hourly (only when something changed) on the operator's hardware, and the newest 168 backups (about a week) are kept. Uploaded files live in the bot's data folder (`data/evidence`) and are deleted together with their report. Data is kept until you erase it, a developer deletes it, or – if the operator enabled it with `/setup retention_days` – closed issues are deleted after that many days without activity. Erased data can remain in backups until those rotate out (about a week). Unpublished knowledge-article drafts built from your reports are deleted when you erase your data; an article a developer has already reviewed and published is the developer's own writing and stays.

## Your choices and rights
- **Edit, add to, or withdraw** your reports: panel → **My issues**.
- **Turn DMs off**: panel → **Settings** → **Turn update messages off**.
- **Delete all my data**: panel → **Settings** → **Delete my data**. This deletes your reports, the files you uploaded, your follows and settings. If yours is the only report on an issue developers have already worked on, the issue stays but your details are removed. What the bot posted about your reports in the developers' threads is deleted as well. Messages you wrote yourself in an issue thread, and DMs already sent, are separate Discord messages: ask a moderator to remove thread messages.
- Ask the operator for a copy of your data or to delete it, using the contact above.
- If you remove your account from Discord, ask the operator to delete your data; the bot cannot tell when an account has been closed.

## Please don't submit
Passwords, tokens, payment details, or other people's personal information. **Log files can contain your Windows user name, computer name or IP address** – remove those before uploading.

## Children
Discord requires users to be at least 13 (or the minimum age in their country). The bot is not designed for younger children and does not knowingly collect their data.

## Security
Keep the bot token secret and rotate it if exposed. Access to the database and exports is limited to the operator and developers. The operator will tell Discord and affected people about any breach affecting Discord user data as required.

## Changes
Changes are published in this file; the date above shows the latest update.
