// "API prompt": text a user pastes into an AI agent so it knows how to use SpaceLens.
// Built from docs/AI_GUIDE.md (imported at build time) so it cannot drift from the guide:
// the rules, connection table, workflow, tool table and error table are cut out of it.

export interface PromptOptions {
  restUrl: string;
  token: string;
}

export const DEFAULT_REST_URL = 'http://127.0.0.1:7878';
export const TOKEN_PLACEHOLDER = '<TOKEN>';

/** Body of the `## <n>. …` section (without its heading line), or '' when missing. */
export function section(md: string, n: number): string {
  const lines = md.split('\n');
  const start = lines.findIndex((l) => new RegExp(`^## ${n}\\.`).test(l));
  if (start < 0) return '';
  let end = lines.findIndex((l, i) => i > start && l.startsWith('## '));
  if (end < 0) end = lines.length;
  return lines.slice(start + 1, end).join('\n').trim();
}

/** First fenced code block of a section, fences included. */
export function firstFence(md: string): string {
  const m = md.match(/```[a-z]*\n[\s\S]*?\n```/);
  return m ? m[0] : '';
}

/** First markdown table of a section. */
export function firstTable(md: string): string {
  const rows: string[] = [];
  for (const l of md.split('\n')) {
    if (l.startsWith('|')) rows.push(l);
    else if (rows.length) break;
  }
  return rows.join('\n');
}

export function buildApiPrompt(guide: string, o: PromptOptions): string {
  const rest = o.restUrl.replace(/\/+$/, '');
  const token = o.token || TOKEN_PLACEHOLDER;
  const parts = [
    '# SpaceLens: how to use it (instructions for an AI agent)',
    'SpaceLens keeps a cache of every installed app on this Linux machine, its disk use, install date and last use. Read the cache. Never scan the disk yourself. Every change is a plan that a human approves in the SpaceLens app.',
    '## Connect',
    section(guide, 2),
    `REST over TCP (start it with \`slens serve --tcp 127.0.0.1:7878\`):\n\n- Base URL: ${rest}\n- Header: \`Authorization: Bearer ${token}\`\n- OpenAPI: ${rest}/openapi.json\n- Create a token: \`slens token create <name> --scopes read,propose\``,
    '## Rules',
    section(guide, 1),
    '## Workflow: plan, human approves, then execute',
    firstFence(section(guide, 3)),
    '## Tools',
    firstTable(section(guide, 4)),
    '## Errors',
    section(guide, 7),
  ];
  return parts.filter(Boolean).join('\n\n') + '\n';
}
