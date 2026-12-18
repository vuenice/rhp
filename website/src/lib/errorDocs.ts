import catalog from '../data/errorCatalog.json';
import { siteUrl } from './paths';

export interface DiagnosticEntry {
  code: string;
  kind: 'diagnostic';
  category: string;
  title: string;
  summary: string;
  explanation: string;
  example: string | null;
  fix: string | null;
}

export interface LintRuleEntry {
  code: string;
  kind: 'lint';
  category: string;
  title: string;
  summary: string;
  explanation: string;
  badExample: string;
  goodExample: string;
}

export type ErrorDocEntry = DiagnosticEntry | LintRuleEntry;

export const diagnostics: DiagnosticEntry[] = catalog.diagnostics as DiagnosticEntry[];
export const lintRules: LintRuleEntry[] = catalog.lintRules as LintRuleEntry[];
export const allErrorEntries: ErrorDocEntry[] = [...diagnostics, ...lintRules];

export function absoluteUrl(path: string, site?: URL): string {
  const baseOrigin = site ? site.origin : 'https://vuenice.github.io';
  return new URL(siteUrl(path), baseOrigin).toString();
}

export function renderDiagnosticMarkdown(entry: DiagnosticEntry, site?: URL): string {
  const lines: string[] = [
    `# ${entry.code}: ${entry.title}`,
    '',
    `- **Code:** \`${entry.code}\``,
    `- **Kind:** Compiler / Static Diagnostic`,
    `- **Category:** ${entry.category}`,
    `- **CLI Command:** \`rhp explain ${entry.code}\``,
    `- **Canonical URL:** ${absoluteUrl(`/lint_errors/${entry.code}.md`, site)}`,
    '',
    '## Summary',
    '',
    entry.summary,
    '',
    '## Detailed Explanation',
    '',
    entry.explanation,
  ];

  if (entry.example) {
    lines.push('', '## Example Triggering This Error', '', '```rhp', entry.example, '```');
  }

  if (entry.fix) {
    lines.push('', '## How to Fix', '', entry.fix);
  }

  lines.push(
    '',
    '## Related Documentation',
    '',
    `- [Error Handling & Diagnostics](${absoluteUrl('/docs/guide/error-handling.md', site)})`,
    `- [Linter & Static Typing](${absoluteUrl('/docs/tooling/linter.md', site)})`,
    `- [All Error & Lint Codes](${absoluteUrl('/lint_errors/index.md', site)})`,
    ''
  );

  return lines.join('\n');
}

export function renderLintRuleMarkdown(entry: LintRuleEntry, site?: URL): string {
  const lines: string[] = [
    `# ${entry.code}: ${entry.title}`,
    '',
    `- **Rule Code:** \`${entry.code}\``,
    `- **Kind:** Linter Rule`,
    `- **Category:** ${entry.category}`,
    `- **CLI Command:** \`rhp run lint\``,
    `- **Canonical URL:** ${absoluteUrl(`/lint_errors/${entry.code}.md`, site)}`,
    '',
    '## Description',
    '',
    entry.explanation,
    '',
    '## Bad Example',
    '',
    '```rhp',
    entry.badExample,
    '```',
    '',
    '## Good Example',
    '',
    '```rhp',
    entry.goodExample,
    '```',
    '',
    '## Related Documentation',
    '',
    `- [Linter & Static Typing](${absoluteUrl('/docs/tooling/linter.md', site)})`,
    `- [Error Handling & Diagnostics](${absoluteUrl('/docs/guide/error-handling.md', site)})`,
    `- [All Error & Lint Codes](${absoluteUrl('/lint_errors/index.md', site)})`,
    ''
  ];

  return lines.join('\n');
}

export function renderErrorEntryMarkdown(entry: ErrorDocEntry, site?: URL): string {
  return entry.kind === 'diagnostic'
    ? renderDiagnosticMarkdown(entry, site)
    : renderLintRuleMarkdown(entry, site);
}

export function renderErrorIndexMarkdown(site?: URL): string {
  const lines: string[] = [
    '# RHP Diagnostic Codes & Lint Rules',
    '',
    '> Machine-readable Markdown reference for every RHP compiler diagnostic (`RHPxxxx`) and linter rule (`kebab-case`).',
    '> AI agents can fetch any individual error at `/lint_errors/<CODE>.md`.',
    '',
    '## Compiler & Static Diagnostic Codes',
    '',
    '| Code | Title | Category | Markdown URL |',
    '| :--- | :--- | :--- | :--- |',
  ];

  for (const d of diagnostics) {
    const url = absoluteUrl(`/lint_errors/${d.code}.md`, site);
    lines.push(`| \`${d.code}\` | ${d.title} | ${d.category} | [${d.code}.md](${url}) |`);
  }

  lines.push(
    '',
    '## Linter Rules',
    '',
    '| Rule Code | Name | Category | Markdown URL |',
    '| :--- | :--- | :--- | :--- |'
  );

  for (const r of lintRules) {
    const url = absoluteUrl(`/lint_errors/${r.code}.md`, site);
    lines.push(`| \`${r.code}\` | ${r.title} | ${r.category} | [${r.code}.md](${url}) |`);
  }

  lines.push('');
  return lines.join('\n');
}
