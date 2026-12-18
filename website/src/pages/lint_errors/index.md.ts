import { renderErrorIndexMarkdown } from '../../lib/errorDocs';

export async function GET({ site }: { site?: URL }) {
  const markdown = renderErrorIndexMarkdown(site);
  return new Response(markdown, {
    headers: {
      'Content-Type': 'text/markdown; charset=utf-8',
      'Cache-Control': 'public, max-age=3600',
    },
  });
}
