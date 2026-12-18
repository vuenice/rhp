import { getCollection } from 'astro:content';
import { docsNavigation } from '../data/docsNav';
import { absoluteUrl, diagnostics, lintRules } from '../lib/errorDocs';

export async function GET({ site }: { site?: URL }) {
  const docs = await getCollection('docs');
  const docsBySlug = new Map(docs.map((doc) => [doc.id, doc]));
  const seenSlugs = new Set<string>();

  const lines: string[] = [
    '# RHP Programming Language',
    '',
    '> RHP (Rust-Hyper-PHP) is a statically-typed, zero-GC, AOT/VM-compiled programming language with PHP-like ergonomics and Rust-level performance and safety.',
    '',
    '## AI & Agent Resources',
    '',
    `- [Full Documentation (Single File)](${absoluteUrl('/llms-full.txt', site)}): Complete RHP documentation, language guide, reference, and all diagnostic/lint error explanations in a single text file.`,
    `- [Diagnostic & Lint Error Index](${absoluteUrl('/lint_errors/index.md', site)}): Index of all compiler diagnostic codes (\`RHPxxxx\`) and linter rules with individual Markdown URLs at \`/lint_errors/<CODE>.md\`.`,
    '',
  ];

  for (const section of docsNavigation) {
    lines.push(`## ${section.title}`, '');
    for (const item of section.items) {
      seenSlugs.add(item.slug);
      const doc = docsBySlug.get(item.slug);
      const desc = doc?.data?.description ? `: ${doc.data.description}` : '';
      const url = absoluteUrl(`/docs/${item.slug}.md`, site);
      lines.push(`- [${item.title}](${url})${desc}`);
    }
    lines.push('');
  }

  const remainingDocs = docs.filter((d) => !seenSlugs.has(d.id));
  if (remainingDocs.length > 0) {
    lines.push('## Additional Documentation', '');
    for (const doc of remainingDocs) {
      const desc = doc.data?.description ? `: ${doc.data.description}` : '';
      const url = absoluteUrl(`/docs/${doc.id}.md`, site);
      lines.push(`- [${doc.data.title}](${url})${desc}`);
    }
    lines.push('');
  }

  lines.push('## Compiler Diagnostic Codes', '');
  for (const d of diagnostics) {
    const url = absoluteUrl(`/lint_errors/${d.code}.md`, site);
    lines.push(`- [${d.code}: ${d.title}](${url}): ${d.summary}`);
  }
  lines.push('');

  lines.push('## Linter Rules', '');
  for (const r of lintRules) {
    const url = absoluteUrl(`/lint_errors/${r.code}.md`, site);
    lines.push(`- [${r.code}: ${r.title}](${url}): ${r.summary}`);
  }
  lines.push('');

  return new Response(lines.join('\n'), {
    headers: {
      'Content-Type': 'text/plain; charset=utf-8',
      'Cache-Control': 'public, max-age=3600',
    },
  });
}
