import { getCollection } from 'astro:content';
import { docsNavigation } from '../data/docsNav';
import { absoluteUrl, allErrorEntries, renderErrorEntryMarkdown } from '../lib/errorDocs';

export async function GET({ site }: { site?: URL }) {
  const docs = await getCollection('docs');
  const docsBySlug = new Map(docs.map((doc) => [doc.id, doc]));
  const seenSlugs = new Set<string>();

  const chunks: string[] = [
    '# RHP Programming Language — Complete Documentation',
    '',
    '> RHP (Rust-Hyper-PHP) is a statically-typed, zero-GC, AOT/VM-compiled programming language with PHP-like ergonomics and Rust-level performance and safety.',
    `> Index: ${absoluteUrl('/llms.txt', site)}`,
    `> Lint & Diagnostic Errors Index: ${absoluteUrl('/lint_errors/index.md', site)}`,
    '',
  ];

  const appendDoc = (slug: string, sectionTitle?: string) => {
    const doc = docsBySlug.get(slug);
    if (!doc) return;
    seenSlugs.add(slug);
    const url = absoluteUrl(`/docs/${slug}.md`, site);
    chunks.push(
      '---',
      '',
      `# ${doc.data.title}`,
      '',
      `- **Section:** ${sectionTitle || doc.data.section}`,
      `- **URL:** ${url}`,
      ...(doc.data.description ? [`- **Description:** ${doc.data.description}`] : []),
      '',
      (doc.body || '').trim(),
      ''
    );
  };

  for (const section of docsNavigation) {
    for (const item of section.items) {
      appendDoc(item.slug, section.title);
    }
  }

  for (const doc of docs) {
    if (!seenSlugs.has(doc.id)) {
      appendDoc(doc.id);
    }
  }

  chunks.push(
    '---',
    '',
    '# Diagnostic Codes & Lint Rules Reference',
    ''
  );

  for (const entry of allErrorEntries) {
    chunks.push('---', '', renderErrorEntryMarkdown(entry, site));
  }

  return new Response(chunks.join('\n'), {
    headers: {
      'Content-Type': 'text/plain; charset=utf-8',
      'Cache-Control': 'public, max-age=3600',
    },
  });
}
