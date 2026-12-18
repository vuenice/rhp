import { allErrorEntries, renderErrorEntryMarkdown, type ErrorDocEntry } from '../../lib/errorDocs';

export async function getStaticPaths() {
  return allErrorEntries.map((entry) => ({
    params: { code: entry.code },
    props: { entry },
  }));
}

export async function GET({ props, site }: { props: { entry: ErrorDocEntry }; site?: URL }) {
  const markdown = renderErrorEntryMarkdown(props.entry, site);
  return new Response(markdown, {
    headers: {
      'Content-Type': 'text/markdown; charset=utf-8',
      'Cache-Control': 'public, max-age=3600',
    },
  });
}
