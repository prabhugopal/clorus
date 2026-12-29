// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import starlightSidebarTopics from 'starlight-sidebar-topics';
import { repo, topics } from './pages.mjs';

const base = (process.env.DOCS_BASE ?? '/').replace(/\/?$/, '/');

export default defineConfig({
  // Where the site is published: for GitHub Pages, the workflow sets these
  // (DOCS_SITE=https://prabhugopal.github.io DOCS_BASE=/clorus).
  site: process.env.DOCS_SITE,
  base: process.env.DOCS_BASE ?? '/',
  integrations: [
    starlight({
      title: 'Clorus',
      description: 'Clojure, compiled to native code, with Rust crates as its host library.',
      // From docs/logo, copied by scripts/sync.mjs.
      logo: { src: './src/assets/clorus.svg' },
      favicon: '/favicon.svg',
      head: [{ tag: 'link', attrs: { rel: 'icon', href: `${base}favicon.ico`, sizes: 'any' } }],
      customCss: [
        '@fontsource/ibm-plex-sans/400.css',
        '@fontsource/ibm-plex-sans/600.css',
        '@fontsource/ibm-plex-mono/400.css',
        './src/styles/theme.css',
      ],
      social: [{ icon: 'github', label: 'GitHub', href: repo }],
      // One topic per part of the docs, each with its own sidebar.
      plugins: [
        starlightSidebarTopics(
          topics.map((topic) => ({
            label: topic.label,
            icon: topic.icon,
            link: `${topic.groups[0].pages[0].route}/`,
            items: topic.groups.map((group) => ({ label: group.label, items: group.pages.map((p) => p.route) })),
          })),
        ),
      ],
    }),
  ],
});
