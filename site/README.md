# The docs site

Clorus's documentation as a site, built with
[Astro Starlight](https://starlight.astro.build) and published to GitHub
Pages by `.github/workflows/docs.yml`.

The pages are made from the repository's own files, so `docs/` stays the
one copy of the docs: [`pages.mjs`](pages.mjs) lists each page's source,
its route and its place in the sidebar, and `npm run sync` turns each
source into a page. It takes the source's first heading as the title, and
rewrites links: to another page, its route on the site; to any other file,
that file on GitHub. A link to a file that does not exist fails the sync.
The only page written here is the home page,
[`src/content/docs/index.mdx`](src/content/docs/index.mdx). The example
pages are made from `examples/`: each project's README, or its line in
`examples/README.md`, then its source files.

```bash
cd site
npm ci
npm run dev           # sync, then serve at http://localhost:4321
npm run build         # sync, then build into dist/
npm run check-links   # every link in dist/ that points into the site
```

To add a page, write it under `docs/` and add it to `pages.mjs`.
