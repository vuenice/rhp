#!/usr/bin/env node
/**
 * Syncs compiler diagnostic codes (src/diagnostic/codes.rs) and lint rules
 * (src/lint/rules.rs) into website/src/data/errorCatalog.json for static
 * Markdown generation at /lint_errors/<CODE>.md and /llms.txt.
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');

function unescapeRustString(raw) {
  let out = '';
  for (let i = 0; i < raw.length; i++) {
    if (raw[i] === '\\' && i + 1 < raw.length) {
      const next = raw[i + 1];
      if (next === 'n') { out += '\n'; i++; }
      else if (next === 'r') { out += '\r'; i++; }
      else if (next === 't') { out += '\t'; i++; }
      else if (next === '\\') { out += '\\'; i++; }
      else if (next === '"') { out += '"'; i++; }
      else if (next === '\'') { out += '\''; i++; }
      else { out += raw[i]; }
    } else {
      out += raw[i];
    }
  }
  return out;
}

function readStringLiteral(src, startIdx) {
  // startIdx points to opening '"'
  let i = startIdx + 1;
  let raw = '';
  while (i < src.length) {
    if (src[i] === '\\' && i + 1 < src.length) {
      raw += src[i] + src[i + 1];
      i += 2;
      continue;
    }
    if (src[i] === '"') {
      return { value: unescapeRustString(raw), nextIdx: i + 1 };
    }
    raw += src[i];
    i++;
  }
  throw new Error('Unterminated string literal');
}

function extractField(block, fieldName) {
  const re = new RegExp(`\\b${fieldName}\\s*:\\s*`);
  const match = re.exec(block);
  if (!match) return null;
  let idx = match.index + match[0].length;
  while (idx < block.length && /\s/.test(block[idx])) idx++;

  if (block.startsWith('None', idx)) {
    return null;
  }
  if (block.startsWith('Some(', idx)) {
    idx += 'Some('.length;
    while (idx < block.length && /\s/.test(block[idx])) idx++;
    if (block[idx] === '"') {
      return readStringLiteral(block, idx).value;
    }
  }
  if (block[idx] === '"') {
    return readStringLiteral(block, idx).value;
  }
  // Enum or identifier (e.g., RuleCategory::Consistency)
  const identMatch = /^([A-Za-z0-9_:]+)/.exec(block.slice(idx));
  return identMatch ? identMatch[1] : null;
}

function extractStructBlocks(src, structName) {
  const blocks = [];
  const marker = `${structName} {`;
  let pos = 0;
  while (true) {
    const start = src.indexOf(marker, pos);
    if (start === -1) break;
    const prefix = src.slice(Math.max(0, start - 20), start);
    if (/\bstruct\s+$/.test(prefix)) {
      pos = start + marker.length;
      continue;
    }
    let i = start + marker.length;
    let depth = 1;
    let inStr = false;
    while (i < src.length && depth > 0) {
      if (inStr) {
        if (src[i] === '\\') { i += 2; continue; }
        if (src[i] === '"') inStr = false;
      } else {
        if (src[i] === '"') inStr = true;
        else if (src[i] === '{') depth++;
        else if (src[i] === '}') depth--;
      }
      i++;
    }
    blocks.push(src.slice(start + marker.length, i - 1));
    pos = i;
  }
  return blocks;
}

function inferDiagnosticCategory(code) {
  const num = parseInt(code.replace(/^RHP/, ''), 10);
  if (Number.isNaN(num)) return 'Compiler';
  if (num < 100) return 'Lexer';
  if (num < 200) return 'Parser & Syntax';
  if (num < 300) return 'Type System';
  if (num < 400) return 'OOP & Contracts';
  if (num < 500) return 'Linter & Style';
  if (num < 600) return 'Runtime & Extensions';
  return 'Internal Compiler Error';
}

const codesSrc = fs.readFileSync(path.join(repoRoot, 'src/diagnostic/codes.rs'), 'utf8');
const rulesSrc = fs.readFileSync(path.join(repoRoot, 'src/lint/rules.rs'), 'utf8');

const diagnostics = extractStructBlocks(codesSrc, 'DiagnosticCodeInfo').map(block => {
  const code = extractField(block, 'code');
  const title = extractField(block, 'title');
  const summary = extractField(block, 'summary');
  const explanation = extractField(block, 'explanation');
  const example = extractField(block, 'example');
  const fix = extractField(block, 'fix');
  return {
    code,
    kind: 'diagnostic',
    category: inferDiagnosticCategory(code),
    title,
    summary,
    explanation,
    example,
    fix,
  };
});

const categoryLabels = {
  'RuleCategory::Clarity': 'Clarity',
  'RuleCategory::BestPractices': 'Best Practices',
  'RuleCategory::Consistency': 'Consistency',
  'RuleCategory::Deprecation': 'Deprecation',
  'RuleCategory::Maintainability': 'Maintainability',
  'RuleCategory::Redundancy': 'Redundancy',
  'RuleCategory::Security': 'Security',
  'RuleCategory::Safety': 'Safety',
  'RuleCategory::Correctness': 'Correctness',
};

const lintRules = extractStructBlocks(rulesSrc, 'RuleMeta').map(block => {
  const code = extractField(block, 'code');
  const name = extractField(block, 'name');
  const rawCat = extractField(block, 'category');
  const description = extractField(block, 'description');
  const goodExample = extractField(block, 'good_example');
  const badExample = extractField(block, 'bad_example');
  return {
    code,
    kind: 'lint',
    category: categoryLabels[rawCat] || rawCat || 'Lint',
    title: name,
    summary: description,
    explanation: description,
    badExample,
    goodExample,
  };
});

const catalog = {
  generatedAt: new Date().toISOString(),
  diagnostics,
  lintRules,
};

const outPath = path.join(repoRoot, 'website/src/data/errorCatalog.json');
fs.writeFileSync(outPath, JSON.stringify(catalog, null, 2) + '\n', 'utf8');
console.log(`Synced ${diagnostics.length} diagnostic codes and ${lintRules.length} lint rules to ${path.relative(repoRoot, outPath)}`);
