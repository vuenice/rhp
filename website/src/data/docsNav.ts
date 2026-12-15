import { siteUrl } from '../lib/paths';

export interface DocNavItem {
  title: string;
  slug: string;
  href: string;
}

export interface DocNavSection {
  title: string;
  items: DocNavItem[];
}

const item = (title: string, slug: string): DocNavItem => ({
  title,
  slug,
  href: siteUrl(`/docs/${slug}`)
});

export const docsNavigation: DocNavSection[] = [
  {
    title: "Getting Started",
    items: [
      item("Installation", "getting-started/installation"),
      item("Hello World", "getting-started/hello-world"),
      item("Core Architecture", "getting-started/core-architecture"),
      item("CLI Reference", "getting-started/cli-reference"),
    ]
  },
  {
    title: "Language Guide",
    items: [
      item("Variables and Types", "guide/variables-and-types"),
      item("Numeric Types", "guide/numeric-types"),
      item("Operators", "guide/operators"),
      item("Control Flow", "guide/control-flow"),
      item("Functions and Closures", "guide/functions"),
      item("Contracts", "guide/contracts"),
      item("Classes, Objects & Enums", "guide/classes-and-objects"),
      item("Serialization", "guide/serialization"),
      item("Error Handling", "guide/error-handling"),
      item("Modules and Imports", "guide/modules-and-imports"),
      item("Concurrency & Async", "guide/concurrency-async"),
      item("Template Engine (Rade)", "guide/template-engine-rade"),
      item("Standard Library Overview", "guide/standard-library"),
      item("Observability & OpenTelemetry", "guide/observability-opentelemetry"),
    ]
  },
  {
    title: "Reference",
    items: [
      item("Grammar & Syntax Reference", "reference/grammar"),
      item("Lexical & Syntax Architecture", "reference/syntax-architecture"),
      item("Keywords Reference", "reference/keywords"),
      item("Built-in Functions", "reference/builtins"),
      item("Standard Library API", "reference/stdlib-api"),
      item("Deprecated PHP Features", "reference/unsupported-php"),
    ]
  },
  {
    title: "Tooling",
    items: [
      item("Package Manager", "tooling/package-manager"),
      item("Migrate", "tooling/migrate"),
      item("Auto-Formatter", "tooling/formatter"),
      item("Linter & Static Typing", "tooling/linter"),
      item("Editor Setup & LSP", "tooling/editor-setup"),
      item("Playground App", "tooling/playground"),
    ]
  },
  {
    title: "Advanced",
    items: [
      item("Memory Model & Zero-GC", "advanced/memory-model"),
      item("Runtime & Process Architecture", "advanced/runtime-architecture"),
      item("Language Layer & Semantics", "advanced/language-layer"),
      item("FFI & Rust Native Interop", "advanced/ffi-interop"),
      item("Blocking Native FFI Escape Hatch", "advanced/blocking-native-ffi"),
      item("Compiler & VM Internals", "advanced/compiler-internals"),
      item("Pure Closure Optimization", "advanced/pure-closure-optimization"),
      item("Collection Compiler Optimizations", "advanced/collection-compiler-optimizations"),
      item("Collection Value Semantics & Copy-on-Write", "advanced/collection-value-semantics-and-cow"),
      item("Safe Addition & Arithmetic Semantics", "advanced/safe-addition-semantics"),
      item("CPU Preemption & Instruction Budget", "advanced/cpu-preemption"),
    ]
  },
  {
    title: "Community & Meta",
    items: [
      item("Contributing Guide", "contributing"),
      item("Changelog", "changelog"),
      item("Frequently Asked Questions", "faq"),
    ]
  },
  {
    title: "Package",
    items: [
      item("Package", "package"),
    ]
  }
];

// Helper to find prev and next items
export function getPrevNextDocs(currentSlug: string): { prev: DocNavItem | null; next: DocNavItem | null } {
  const flatItems: DocNavItem[] = [];
  for (const section of docsNavigation) {
    for (const item of section.items) {
      flatItems.push(item);
    }
  }

  // Normalize slug
  const cleanSlug = currentSlug.replace(/^\/docs\/?/, '').replace(/\/$/, '');
  const index = flatItems.findIndex(i => i.slug === cleanSlug);

  if (index === -1) {
    return { prev: null, next: null };
  }

  return {
    prev: index > 0 ? flatItems[index - 1] : null,
    next: index < flatItems.length - 1 ? flatItems[index + 1] : null,
  };
}
