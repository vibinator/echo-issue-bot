import {
  ActionRowBuilder, ButtonBuilder, ButtonStyle, EmbedBuilder, StringSelectMenuBuilder,
} from 'discord.js';
import { articles, evidence, issues, prefs, replies, reports, watchers } from './db.js';
import { relatedIssues } from './related.js';
import { trunc } from './text.js';

export const STATUSES = {
  new:               { label: 'New',                emoji: '🆕', color: 0x95a5a6 },
  in_progress:       { label: 'Being fixed',        emoji: '🛠️', color: 0xf39c12 },
  fixed:             { label: 'Fixed',              emoji: '✅', color: 0x2ecc71 },
  cannot_reproduce:  { label: "Can't reproduce",    emoji: '❓', color: 0x9b59b6 },
  wont_fix:          { label: "Won't fix",          emoji: '🚫', color: 0xe74c3c },
};

export const PRIORITIES = {
  critical: { label: 'Critical', emoji: '🔴' },
  high:     { label: 'High',     emoji: '🟠' },
  normal:   { label: 'Normal',   emoji: '🟡' },
  low:      { label: 'Low',      emoji: '🟢' },
};


/** A person on a card: their name when known (a raw <@id> shows as a number to anyone whose client hasn't seen them), else a mention. */
export function person(id, guildId) {
  const n = prefs.name(id, guildId)?.replace(/[\*_~`>|<@#:\[\]()]/g, '').trim();
  return n ? `**${trunc(n, 32)}**` : `<@${id}>`;
}

/** The reporter = whoever sent the first report; others who hit the same problem are counted. */
function reporterText(issueId, stats, guildId) {
  const first = reports.earliest(issueId);
  const who = !first ? '_unknown_' : first.user_id === '0' ? '_removed user_' : person(first.user_id, guildId);
  const others = Math.max(0, stats.users - 1);
  return others ? `${who} + ${others} other${others === 1 ? '' : 's'}` : who;
}

/**
 * `back`: custom id of a button to add that returns to the menu this card was opened from (hidden views only).
 * `viewer`: { dev, report, article, userId } – when given, controls the viewer can't use are left out. Without it
 * (the shared card of an older issue, which everyone sees) every control is shown and the click is checked instead.
 */
export function renderIssue(issue, { back, viewer } = {}) {
  const may = (k) => !viewer || !!viewer[k];
  const st = STATUSES[issue.status] ?? STATUSES.new;
  const pr = PRIORITIES[issue.priority] ?? PRIORITIES.normal;
  const stats = reports.stats(issue.id);
  const latest = reports.forIssue(issue.id).slice(0, 3);  const versions = reports.versions(issue.id);

  const embed = new EmbedBuilder()
    .setTitle(trunc(`${pr.emoji} #${issue.id} · ${issue.title}`, 256))
    .setColor(st.color)
    .addFields(
      { name: 'Status', value: `${st.emoji} ${st.label}${issue.status === 'fixed' && issue.fixed_version ? ` in \`${issue.fixed_version}\`` : ''}`, inline: true },
      { name: 'Priority', value: `${pr.emoji} ${pr.label}`, inline: true },
      { name: 'Type', value: issue.kind === 'install' ? '🔧 Install issue' : '🐞 Bug', inline: true },
      { name: 'Category', value: `${reports.area(issue.id) ? `${reports.area(issue.id)} · ` : ''}${issue.category}`, inline: true },
      { name: 'Reported by', value: reporterText(issue.id, stats, issue.guild_id), inline: true },
      { name: "Who's on it", value: issue.owner_id ? person(issue.owner_id, issue.guild_id) : '_Nobody yet_', inline: true },
      { name: 'Players affected', value: `${stats.users} (${stats.total} report${stats.total === 1 ? '' : 's'})`, inline: true },
    )
    .setTimestamp(issue.updated_at);

  if (versions.length) embed.addFields({ name: 'Game versions', value: trunc(versions.map((v) => `\`${v}\``).join(', '), 300), inline: true });

  if (latest.length) {
    // One field per report so each can show (nearly) its full text instead of a short preview.
    latest.forEach((r, n) => {
      const meta = [r.platform, r.version].filter(Boolean).map((x) => trunc(x, 30)).join(' · ');
      const who = `${r.user_id === '0' ? '_removed user_' : person(r.user_id, issue.guild_id)}${meta ? ` _(${meta})_` : ''}${r.edited_at ? ' ✏️' : ''}`;
      embed.addFields({
        name: n === 0 ? 'Latest reports' : '​',
        value: `• ${who}:\n${trunc(r.text.trim(), 1024 - who.length - 4)}`,
        inline: false,
      });
    });
  }
  // Attachments are private: this public card only says how many there are, never what or where they are.
  const ev = evidence.forIssue(issue.id);
  if (ev.length) {
    embed.addFields({ name: '📎 Screenshots, logs & links', value: `${ev.length} attached – only the person who sent them and the developers can open them.`, inline: false });
  }
  const related = relatedIssues(issue).map((r) => issues.get(r.id)).filter(Boolean);
  if (related.length) {
    embed.addFields({
      name: '🔗 Possibly related',
      value: trunc(related.map((r) => `• **#${r.id}** ${trunc(r.title, 60)} (${(STATUSES[r.status] ?? STATUSES.new).label})`).join('\n'), 600),
    });
  }
  const linked = issue.article_id ? articles.get(issue.article_id) : null;
  if (linked && !linked.draft && linked.enabled) {
    embed.addFields({ name: '📚 Knowledge article', value: trunc(`**${trunc(linked.title, 100)}**
${trunc(linked.body, 500)}${linked.link ? `
🔗 ${linked.link}` : ''}`, 1024) });
  }
  if (issue.dev_note) embed.addFields({ name: '💬 Note from the developers', value: trunc(issue.dev_note, 1024) });
  const answer = viewer?.dev && replies.latest(issue.id); // written to the developers, so other players don't see it
  if (answer?.text) embed.addFields({ name: '↩️ Latest answer from a player', value: trunc(`${person(answer.user_id, issue.guild_id)}: ${answer.text}`, 1024) });
  if (issue.handled_by) embed.setFooter({ text: 'Last updated by a developer' });

  const statusMenu = new StringSelectMenuBuilder().setCustomId(`status:${issue.id}`).setPlaceholder('Change status (developers only)')
    .addOptions(Object.entries(STATUSES).map(([value, s]) => ({ label: s.label, value, emoji: s.emoji, default: value === issue.status })));
  const prioMenu = new StringSelectMenuBuilder().setCustomId(`prio:${issue.id}`).setPlaceholder('Change priority (developers only)')
    .addOptions(Object.entries(PRIORITIES).map(([value, p]) => ({ label: p.label, value, emoji: p.emoji, default: value === issue.priority })));

  const btn = (id, label, emoji) => new ButtonBuilder().setCustomId(`${id}:${issue.id}`).setLabel(label).setEmoji(emoji).setStyle(ButtonStyle.Secondary);
  const mine = !viewer || reports.forIssue(issue.id).some((r) => r.user_id === viewer.userId);
  const reported = !!viewer && reports.hasUser(issue.id, viewer.userId); // already gets every update, so no Follow button
  const following = !!viewer && watchers.has(issue.id, viewer.userId);
  // Few buttons, by role: developers get the actions they use on every issue, players the ones meant for them; everything
  // used less often is one choice away in the "More…" menu (a choice there works exactly like pressing that button).
  const dev = may('dev');
  const playerRow = !viewer || !viewer.dev; // a card with no viewer is shared (older issues): it carries both rows
  const followBtn = following ? btn('follow', 'Unfollow', '🔕') : btn('follow', 'Follow', '🔔'); // says what pressing it does
  const backBtn = back && new ButtonBuilder().setCustomId(back).setLabel('Back').setEmoji('⬅️').setStyle(ButtonStyle.Secondary);
  const ownFiles = !viewer || viewer.dev || ev.some((e) => e.user_id === viewer.userId); // others' attachments are private
  const canFollowUp = may('report') && !!viewer && (mine || following);
  const more = [
    dev && ['merge', 'Merge into another issue…', '🔀', 'Same problem as another issue'],
    dev && ['rmrep', 'Remove a report', '🗑️', "Take one player's report off this issue"],
    dev && ['retitle', 'Edit title / category', '✏️'],
    (dev || may('article')) && ['mkart', 'Make knowledge article', '📚', 'Write a quick fix from this issue'],
    (dev || may('article')) && ['lkart', 'Link knowledge article', '🔗', 'Show an existing article to its reporters'],
    !playerRow && ['history', 'History', '📜', 'Everything that happened on this issue'],
    !playerRow && may('report') && !reported && ['plus', 'I have this too', '🙋', 'Add your own report to it'],
    !playerRow && !reported && ['follow', following ? 'Unfollow' : 'Follow', following ? '🔕' : '🔔', 'Messages when its status changes'],
    (!viewer || (!playerRow && may('report') && reported)) && ['editmine', 'Edit my report', '✏️'],
    (!viewer || (!playerRow && canFollowUp)) && ['addev', 'Add screenshots / logs', '📎'],
  ].filter(Boolean);
  const rows = [
    ...(dev ? [new ActionRowBuilder().addComponents(statusMenu), new ActionRowBuilder().addComponents(prioMenu)] : []),
    playerRow && [
      may('report') && !reported && btn('plus', 'I have this too', '🙋'), // not for people whose report is already on it
      !reported && followBtn,
      btn('history', 'History', '📜'),
      !dev && ownFiles && btn('evall', 'View attachments', '📎'),
      !dev && backBtn,
    ],
    dev && [
      btn('assign', 'Assign to me', '🙌'),
      btn('note', 'Send Response to Requester', '💬'),
      ownFiles && btn('evall', 'View attachments', '📎'),
      issue.talk_thread_id && btn('talk', 'Developer thread', '🧵'),
      backBtn,
    ],
    more.length && new ActionRowBuilder().addComponents(new StringSelectMenuBuilder().setCustomId(`more:${issue.id}`).setPlaceholder('More…')
      .addOptions(more.map(([value, label, emoji, description]) => ({ value, label, emoji, ...(description ? { description } : {}) })))),
  ].filter(Boolean).map((r) => (Array.isArray(r) ? r.filter(Boolean) : r)).filter((r) => (r.components ? r.components.length : r.length))
    .map((r) => (r.components ? r : new ActionRowBuilder().addComponents(r)));

  return {
    embeds: [embed],
    components: rows,
  };
}
