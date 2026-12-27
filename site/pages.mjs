// What the site is made of: each page's source in the repository, where it
// is served, and its place in the sidebar. The site is built from these
// sources (scripts/sync.mjs), so docs/ stays the one copy of the docs.
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

export const root = new URL('..', import.meta.url).pathname;
export const repo = 'https://github.com/prabhugopal/clorus';

/** A page: `source` (repository path), `route` (site path), and a title
 * where its source's first heading is not the one wanted. */
const page = (source, route, title) => ({ source, route, title });

/** The standard library's reference: its index, then a page for each
 * namespace, as scripts/docs/stdlib-reference generates them. */
function stdlib() {
  const dir = 'docs/reference/stdlib';
  const pages = readdirSync(join(root, dir))
    .filter((name) => name.endsWith('.md') && name !== 'README.md')
    .sort()
    .map((name) => page(`${dir}/${name}`, `reference/stdlib/${name.replace(/\.md$/, '')}`));
  return [page(`${dir}/README.md`, 'reference/stdlib', 'Standard library'), ...pages];
}

/** Every example project (a directory of examples/ with a Clorus.toml),
 * each a page of its own. */
function examples() {
  const dir = join(root, 'examples');
  return readdirSync(dir, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && existsSync(join(dir, entry.name, 'Clorus.toml')))
    .map((entry) => entry.name)
    .sort()
    .map((name) => ({ example: name, source: `examples/${name}`, route: `examples/${name}`, title: name }));
}

export const topics = [
  {
    label: 'Learn',
    icon: 'open-book',
    groups: [
      {
        label: 'Start here',
        pages: [
          page('README.md', 'learn/introduction', 'Introduction'),
          page('docs/guides/GETTING_STARTED.md', 'learn/getting-started'),
          page('docs/VISION.md', 'learn/vision'),
        ],
      },
    ],
  },
  {
    label: 'Guides',
    icon: 'puzzle',
    groups: [
      {
        label: 'Using Clorus',
        pages: [
          page('docs/RUST_INTEROP.md', 'guides/rust-interop'),
          page('docs/guides/PACKAGES.md', 'guides/packages'),
          page('docs/guides/LINKING.md', 'guides/linking'),
          page('docs/guides/DEBUGGING_MEMORY.md', 'guides/debugging-memory'),
        ],
      },
    ],
  },
  {
    label: 'Reference',
    icon: 'information',
    groups: [
      {
        label: 'Reference',
        pages: [
          page('docs/guides/CLI_REFERENCE.md', 'reference/cli'),
          page('docs/reference/LANGUAGE_SPEC.md', 'reference/language'),
          page('docs/CORE_COVERAGE.md', 'reference/core-coverage'),
        ],
      },
      { label: 'Standard library', pages: stdlib() },
    ],
  },
  {
    label: 'Examples',
    icon: 'rocket',
    groups: [{ label: 'Examples', pages: [page('examples/README.md', 'examples', 'Examples'), ...examples()] }],
  },
  {
    label: 'Internals',
    icon: 'setting',
    groups: [
      {
        label: 'How Clorus works',
        pages: [
          page('docs/ARCHITECTURE.md', 'internals/architecture'),
          page('docs/design/MEMORY.md', 'internals/memory'),
          page('docs/design/LAZY_SEQUENCES.md', 'internals/lazy-sequences'),
          page('docs/design/ERRORS.md', 'internals/errors'),
          page('docs/design/PERFORMANCE.md', 'internals/performance'),
          page('docs/design/COMPUTE.md', 'internals/compute'),
        ],
      },
      {
        label: 'Working on Clorus',
        pages: [
          page('docs/guides/TESTING.md', 'internals/testing'),
          page('docs/benchmarks/interop-build.md', 'internals/interop-build-costs'),
          page('docs/BETA.md', 'internals/beta'),
        ],
      },
    ],
  },
];

export const pages = topics.flatMap((topic) => topic.groups.flatMap((group) => group.pages));

/** The first `# ` heading of a Markdown file, as plain text. */
export function heading(path) {
  const found = readFileSync(join(root, path), 'utf8').match(/^# (.+)$/m);
  return found && found[1].replace(/`/g, '');
}
