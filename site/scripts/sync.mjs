// Makes the site's pages from their sources in the repository (pages.mjs):
// each becomes src/content/docs/<route>.md with Starlight's frontmatter, its
// first heading as the title, and its links rewritten: to another page, its
// route on the site; to any other file in the repository, that file on
// GitHub. A link to a file that does not exist fails the sync, so a broken
// link in docs/ is found here.
import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { dirname, extname, join, posix } from 'node:path';
import { heading, pages, repo, root } from '../pages.mjs';

const base = (process.env.DOCS_BASE ?? '/').replace(/\/?$/, '/');
const out = new URL('../src/content/docs/', import.meta.url).pathname;
const broken = [];

// Each source, and an example's directory, to its page's route.
const routes = new Map();
for (const p of pages) {
  routes.set(p.source, p.route);
  if (p.example) routes.set(`${p.source}/README.md`, p.route);
}

/** `target`, a link in the file `from`, as the site links to it. */
function link(target, from) {
  if (/^[a-z][a-z0-9+.-]*:/i.test(target) || target.startsWith('#')) return target;
  const [path, anchor] = target.split('#');
  const resolved = posix.normalize(posix.join(posix.dirname(from), path)).replace(/\/$/, '');
  const hash = anchor === undefined ? '' : `#${anchor}`;
  const route = routes.get(resolved);
  if (route !== undefined) return `${base}${route}/${hash}`;
  const file = join(root, resolved);
  if (!resolved.startsWith('..') && existsSync(file)) {
    return `${repo}/${statSync(file).isDirectory() ? 'tree' : 'blob'}/main/${resolved}${hash}`;
  }
  broken.push(`${from}: ${target}`);
  return target;
}

/** `line` with its links rewritten, outside code spans. */
function relink(line, from) {
  if (/^\s*\[[^\]]+\]:\s*\S/.test(line)) {
    return line.replace(/^(\s*\[[^\]]+\]:\s*)(\S+)/, (_, head, target) => head + link(target, from));
  }
  return line
    .split(/(`+[^`]*`+)/)
    .map((part, i) => (i % 2 ? part : part.replace(/\]\(([^)\s]+)((?:\s+"[^"]*")?)\)/g, (_, t, title) => `](${link(t, from)}${title})`)))
    .join('');
}

/** Markdown's text with its markup taken out, for a description. */
const plain = (text) =>
  text
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/[`*_]/g, '')
    .replace(/\s+/g, ' ')
    .trim();

/** A description from a body's first paragraph: at most a sentence or two. */
function describe(body) {
  const paragraph = body
    .split(/\n\s*\n/)
    .map((p) => p.trim())
    .find((p) => p && !/^(#|```|\||[-*] |<|\[!\[)/.test(p));
  if (!paragraph) return undefined;
  const text = plain(paragraph);
  if (text.length <= 200) return text;
  const stop = text.lastIndexOf('. ', 200);
  return stop > 60 ? text.slice(0, stop + 1) : `${text.slice(0, 197).replace(/\s+\S*$/, '')}…`;
}

/** A Markdown file's body: links rewritten, without its title heading or
 * the badges under it. */
function body(source) {
  const lines = readFileSync(join(root, source), 'utf8').split('\n');
  const kept = [];
  let fence = null;
  let titled = false;
  for (const line of lines) {
    const opens = line.match(/^\s*(`{3,}|~{3,})/);
    if (fence) {
      if (opens && opens[1][0] === fence[0] && opens[1].length >= fence.length) fence = null;
      kept.push(line);
      continue;
    }
    if (opens) {
      fence = opens[1];
      kept.push(line);
      continue;
    }
    if (!titled && /^# /.test(line)) {
      titled = true;
      continue;
    }
    // Above the title, HTML (the README's logo) is GitHub's: the site
    // shows the logo itself.
    if (!titled && (/^\s*</.test(line) || !line.trim())) continue;
    if (titled && kept.every((l) => !l.trim()) && /^\s*\[!\[/.test(line)) continue;
    kept.push(relink(line, source));
  }
  return kept.join('\n').replace(/^\s+/, '');
}

/** A fence that `text` cannot end. */
const fenceFor = (text) => '`'.repeat(Math.max(3, ...[...text.matchAll(/`+/g)].map((m) => m[0].length + 1)));
const languages = { '.clrs': 'clojure', '.toml': 'toml', '.rs': 'rust' };

/** The examples' one-line descriptions, from examples/README.md's table. */
function exampleDescriptions() {
  const described = new Map();
  for (const row of readFileSync(join(root, 'examples/README.md'), 'utf8').matchAll(/^\|\s*\[`?([\w-]+)`?\]\([^)]*\)\s*\|(.+)\|\s*$/gm)) {
    described.set(row[1], row[2].trim());
  }
  return described;
}

/** An example project's page: its README, or its line in the examples'
 * table, then how to run it and every source file it has. */
function examplePage(p, described) {
  const readme = `${p.source}/README.md`;
  const parts = [];
  if (existsSync(join(root, readme))) parts.push(body(readme));
  else if (described.has(p.example)) parts.push(relink(described.get(p.example), 'examples/README.md'));
  parts.push(`## Run it\n\n\`\`\`bash\ncd examples/${p.example}\nclorus run\n\`\`\``);
  parts.push('## The code');
  const files = execFileSync('git', ['ls-files', p.source], { cwd: root, encoding: 'utf8' })
    .split('\n')
    .filter((f) => languages[extname(f)]);
  for (const file of files) {
    const text = readFileSync(join(root, file), 'utf8').replace(/\n$/, '');
    const fence = fenceFor(text);
    // The file's name as the code block's title (Expressive Code).
    parts.push(`${fence}${languages[extname(file)]} title=${JSON.stringify(file.slice(p.source.length + 1))}\n${text}\n${fence}`);
  }
  return parts.join('\n\n');
}

/** Frontmatter: JSON strings are YAML strings too. */
const frontmatter = (fields) =>
  `---\n${Object.entries(fields)
    .filter(([, v]) => v !== undefined)
    .map(([k, v]) => `${k}: ${JSON.stringify(v)}`)
    .join('\n')}\n---\n\n`;

// The pages made last time go, the hand-written ones (index.mdx) stay.
for (const top of new Set(pages.map((p) => p.route.split('/')[0]))) {
  rmSync(join(out, top), { recursive: true, force: true });
  rmSync(join(out, `${top}.md`), { force: true });
}

const described = exampleDescriptions();
for (const p of pages) {
  const text = p.example ? examplePage(p, described) : body(p.source);
  const readmeTitle = p.example && existsSync(join(root, p.source, 'README.md')) && heading(`${p.source}/README.md`);
  const title = readmeTitle || p.title || heading(p.source) || p.route;
  const description = p.example ? plain(described.get(p.example) ?? '') || undefined : describe(text);
  const editUrl = p.example ? `${repo}/tree/main/${p.source}` : `${repo}/edit/main/${p.source}`;
  // A route other routes are under is an index page.
  const nested = pages.some((other) => other.route.startsWith(`${p.route}/`));
  const file = join(out, nested ? `${p.route}/index.md` : `${p.route}.md`);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, frontmatter({ title, description, editUrl }) + text + '\n');
}

// The logo, from docs/logo: the mark for the header and the home page,
// the icons for browsers' tabs.
const logo = join(root, 'docs/logo');
const assets = new URL('../src/assets/', import.meta.url).pathname;
const pub = new URL('../public/', import.meta.url).pathname;
mkdirSync(assets, { recursive: true });
mkdirSync(pub, { recursive: true });
copyFileSync(join(logo, 'clorus.svg'), join(assets, 'clorus.svg'));
for (const icon of ['favicon.svg', 'favicon.ico']) copyFileSync(join(logo, icon), join(pub, icon));

if (broken.length) {
  console.error(`Links to files that do not exist:\n  ${broken.join('\n  ')}`);
  process.exit(1);
}
console.log(`synced ${pages.length} pages`);
