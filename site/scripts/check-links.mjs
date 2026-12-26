// Checks every link in the built site (dist/) that points into it: the
// page exists, and so does the heading or element an anchor names.
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

const dist = new URL('../dist/', import.meta.url).pathname;
const base = (process.env.DOCS_BASE ?? '/').replace(/\/?$/, '/');

const html = [];
(function walk(dir) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) walk(path);
    else if (name.endsWith('.html')) html.push(path);
  }
})(dist);

const ids = new Map();
const idsOf = (file) => {
  if (!ids.has(file)) ids.set(file, new Set([...readFileSync(file, 'utf8').matchAll(/\sid="([^"]+)"/g)].map((m) => m[1])));
  return ids.get(file);
};

/** The built file a site path is served from. */
const fileOf = (path) => {
  const local = join(dist, decodeURIComponent(path.slice(base.length)));
  return path.endsWith('/') ? join(local, 'index.html') : existsSync(`${local}.html`) ? `${local}.html` : local;
};

const broken = [];
for (const file of html) {
  const page = `/${file.slice(dist.length).replace(/index\.html$/, '')}`;
  // Where the page is served, to resolve its relative links as a browser does.
  const served = new URL(`${base}${page.slice(1)}`, 'http://site');
  for (const [, href] of readFileSync(file, 'utf8').matchAll(/<a\s[^>]*?href="([^"]+)"/g)) {
    if (/^[a-z][a-z0-9+.-]*:/i.test(href)) continue;
    const resolved = new URL(href.replace(/&amp;/g, '&'), served);
    const [path, anchor] = [resolved.pathname, resolved.hash.slice(1)];
    const target = path === served.pathname ? file : path.startsWith(base) ? fileOf(path) : null;
    if (target === null) {
      broken.push(`${page}: ${href} (not under ${base})`);
    } else if (!existsSync(target)) {
      broken.push(`${page}: ${href}`);
    } else if (anchor && target.endsWith('.html') && !idsOf(target).has(decodeURIComponent(anchor))) {
      broken.push(`${page}: ${href} (no #${anchor} there)`);
    }
  }
}
if (broken.length) {
  console.error(`Broken links:\n  ${broken.join('\n  ')}`);
  process.exit(1);
}
console.log(`checked the links in ${html.length} pages`);
