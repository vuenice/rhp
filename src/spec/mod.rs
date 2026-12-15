//! Built-in canonical language specification (`rhp spec`) and `AGENTS.md` support.

pub mod agents;
pub mod errors;
pub mod facades;
pub mod grammar;

use std::fs;
use std::path::PathBuf;
use std::process;

pub use agents::{
    check_agents_md_staleness, find_agents_md, generate_agents_md, is_version_older,
    parse_agents_md_version, AgentsMdStaleness,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecSection {
    All,
    Grammar,
    Types,
    Facades,
    Errors,
}

impl SpecSection {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "grammar" | "syntax" => Some(Self::Grammar),
            "types" | "type" | "async" | "ownership" => Some(Self::Types),
            "facades" | "facade" | "stdlib" => Some(Self::Facades),
            "errors" | "error" | "diagnostics" => Some(Self::Errors),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecFormat {
    Markdown,
    Json,
}

impl SpecFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "md" | "markdown" => Some(Self::Markdown),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

/// Generate the compact, dense Markdown specification for AI agents (~2–4k tokens).
pub fn generate_agent_spec(section: SpecSection) -> String {
    let version = env!("CARGO_PKG_VERSION");
    match section {
        SpecSection::Grammar => format!(
            "# RHP Canonical Spec (v{})\n\n{}",
            version,
            grammar::GRAMMAR_SECTION.trim_start()
        ),
        SpecSection::Types => format!(
            "# RHP Canonical Spec (v{})\n\n{}",
            version,
            grammar::TYPES_AND_MODEL_SECTION.trim_start()
        ),
        SpecSection::Facades => format!(
            "# RHP Canonical Spec (v{})\n\n{}",
            version,
            facades::FACADES_SECTION.trim_start()
        ),
        SpecSection::Errors => format!(
            "# RHP Canonical Spec (v{})\n\n{}",
            version,
            errors::generate_errors_section().trim_start()
        ),
        SpecSection::All => format!(
            "# RHP Canonical Language Spec (v{})\n\n{}\n{}\n{}\n{}",
            version,
            grammar::GRAMMAR_SECTION.trim_start(),
            grammar::TYPES_AND_MODEL_SECTION.trim_start(),
            facades::FACADES_SECTION.trim_start(),
            errors::generate_errors_section().trim_start(),
        ),
    }
}

/// Generate JSON representation of the compact spec.
pub fn generate_agent_spec_json(section: SpecSection) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let obj = match section {
        SpecSection::Grammar => serde_json::json!({
            "version": version,
            "sections": { "grammar": grammar::GRAMMAR_SECTION }
        }),
        SpecSection::Types => serde_json::json!({
            "version": version,
            "sections": { "types": grammar::TYPES_AND_MODEL_SECTION }
        }),
        SpecSection::Facades => serde_json::json!({
            "version": version,
            "sections": { "facades": facades::FACADES_SECTION }
        }),
        SpecSection::Errors => serde_json::json!({
            "version": version,
            "sections": { "errors": errors::generate_errors_section() }
        }),
        SpecSection::All => serde_json::json!({
            "version": version,
            "sections": {
                "grammar": grammar::GRAMMAR_SECTION,
                "types": grammar::TYPES_AND_MODEL_SECTION,
                "facades": facades::FACADES_SECTION,
                "errors": errors::generate_errors_section(),
            }
        }),
    };
    serde_json::to_string_pretty(&obj).unwrap_or_default()
}

/// Human-readable overview printed by bare `rhp spec` (no TTY auto-detection).
pub fn print_human_overview() {
    let version = env!("CARGO_PKG_VERSION");
    println!(
        concat!(
            "RHP Language Specification (v{ver})\n",
            "====================================\n\n",
            "RHP is a Rust-powered, high-performance PHP-family language with:\n",
            "  - Gradual boundary typing (explicit param/return types & typed properties)\n",
            "  - Ownership & cycle safety (no '&' references; Weak::to() for cycles; readonly shared classes)\n",
            "  - Static stdlib facades (Str, Rune, Arr, File/AFile, HTTP/AHTTP, DB/ADB, Future, Task, etc.)\n",
            "  - Dual execution: AST interpreter ('rhp dev') and Cranelift JIT + Register VM ('rhp build')\n\n",
            "AVAILABLE SPEC SECTIONS:\n",
            "  grammar    Core syntax, operators, control flow, functions, OOP\n",
            "  types      Type system, ownership, shared class rules, async model, unsupported list\n",
            "  facades    Complete stdlib facade signatures\n",
            "  errors     Throwable hierarchy and RHP00xx–RHP99xx diagnostic codes\n\n",
            "USEFUL COMMANDS:\n",
            "  rhp spec --agent                 Output full compact spec (~2-4k tokens)\n",
            "  rhp spec --agent --section=types Output a specific spec section\n",
            "  rhp spec --write-agents [PATH]   Write/update slim AGENTS.md in project root\n",
            "  rhp check --json                 Check files and emit machine-readable diagnostics\n",
            "  rhp explain <CODE>               Explain a diagnostic code (e.g. RHP0201)\n\n",
            "For agents: rhp spec --agent"
        ),
        ver = version
    );
}

fn print_spec_help() {
    println!(
        concat!(
            "rhp spec [OPTIONS]\n\n",
            "Display the RHP language specification or generate AGENTS.md.\n\n",
            "OPTIONS:\n",
            "    --agent, --compact           Output dense canonical spec (~2-4k tokens) for AI agents\n",
            "    --section <SECTION>          Filter section: all (default), grammar, types, facades, errors\n",
            "    --format <md|json>           Output format for --agent (default: md)\n",
            "    --write-agents [PATH]        Write slim hybrid AGENTS.md (default: ./AGENTS.md)\n",
            "    --help, -h                   Show this help message\n"
        )
    );
}

pub fn handle_run_spec(sub_args: &[String]) {
    let mut agent_mode = false;
    let mut section = SpecSection::All;
    let mut format = SpecFormat::Markdown;
    let mut write_agents: Option<PathBuf> = None;

    let mut iter = sub_args.iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            print_spec_help();
            process::exit(0);
        } else if arg == "--agent" || arg == "--compact" {
            agent_mode = true;
        } else if let Some(val) = arg.strip_prefix("--section=") {
            match SpecSection::parse(val) {
                Some(sec) => section = sec,
                None => {
                    eprintln!("Error: Unknown spec section '{}'. Expected: all, grammar, types, facades, errors.", val);
                    process::exit(1);
                }
            }
        } else if arg == "--section" {
            if let Some(next_val) = iter.next() {
                match SpecSection::parse(next_val) {
                    Some(sec) => section = sec,
                    None => {
                        eprintln!("Error: Unknown spec section '{}'. Expected: all, grammar, types, facades, errors.", next_val);
                        process::exit(1);
                    }
                }
            } else {
                eprintln!("Error: --section requires a value.");
                process::exit(1);
            }
        } else if let Some(val) = arg.strip_prefix("--format=") {
            match SpecFormat::parse(val) {
                Some(fmt) => format = fmt,
                None => {
                    eprintln!("Error: Unknown format '{}'. Expected: md, json.", val);
                    process::exit(1);
                }
            }
        } else if arg == "--format" {
            if let Some(next_val) = iter.next() {
                match SpecFormat::parse(next_val) {
                    Some(fmt) => format = fmt,
                    None => {
                        eprintln!("Error: Unknown format '{}'. Expected: md, json.", next_val);
                        process::exit(1);
                    }
                }
            } else {
                eprintln!("Error: --format requires a value.");
                process::exit(1);
            }
        } else if let Some(val) = arg.strip_prefix("--write-agents=") {
            write_agents = Some(PathBuf::from(val));
        } else if arg == "--write-agents" {
            if let Some(next_val) = iter.peek() {
                if !next_val.starts_with('-') {
                    write_agents = Some(PathBuf::from(iter.next().unwrap()));
                } else {
                    write_agents = Some(PathBuf::from("AGENTS.md"));
                }
            } else {
                write_agents = Some(PathBuf::from("AGENTS.md"));
            }
        } else {
            eprintln!("Error: Unknown option '{}'. Run 'rhp spec --help' for usage.", arg);
            process::exit(1);
        }
    }

    if let Some(path) = write_agents {
        let target = if path.is_dir() {
            path.join("AGENTS.md")
        } else {
            path
        };
        let content = generate_agents_md();
        if let Err(e) = fs::write(&target, content) {
            eprintln!("Error writing '{}': {}", target.display(), e);
            process::exit(1);
        }
        println!("✨ Wrote '{}' (v{})", target.display(), env!("CARGO_PKG_VERSION"));
        process::exit(0);
    }

    if !agent_mode {
        print_human_overview();
        process::exit(0);
    }

    match format {
        SpecFormat::Markdown => print!("{}", generate_agent_spec(section)),
        SpecFormat::Json => println!("{}", generate_agent_spec_json(section)),
    }
    process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_spec_stays_within_2k_to_4k_token_budget() {
        let spec = generate_agent_spec(SpecSection::All);
        let bytes = spec.len();
        // ~4 chars per token => ~2k–4k tokens is ~8,000–16,000 bytes.
        assert!(
            (6_000..=16_500).contains(&bytes),
            "Agent spec size ({} bytes) drifted outside target ~2-4k token budget (6k-16.5k bytes)",
            bytes
        );
    }

    #[test]
    fn agent_spec_covers_all_vm_facades() {
        let spec = generate_agent_spec(SpecSection::Facades);
        let expected_facades = [
            "Bool", "Validate", "Debug", "Csv", "Str", "Rune", "Arr", "Future", "Sys",
            "File", "AFile", "HTTP", "AHTTP", "Log", "DB", "ADB", "Int", "Float",
            "Session", "Cookie", "Request", "Response", "Image", "URL", "Crypt",
            "Html", "Regex", "RegexMatch", "Glob", "Json", "Fiber", "Memory", "Weak",
            "Trace", "Reflect", "Time", "Duration", "Ip", "Compress", "Uniq",
            "Path", "Socket", "Binary", "WebSocket", "View", "Task", "Semaphore",
        ];
        for facade in expected_facades {
            let needle = format!("`{}`", facade);
            assert!(
                spec.contains(&needle),
                "Facade {} missing from FACADES_SECTION",
                facade
            );
        }
    }

    #[test]
    fn agent_spec_covers_all_diagnostic_ranges() {
        let spec = generate_agent_spec(SpecSection::Errors);
        for prefix in ["RHP00xx", "RHP01xx", "RHP02xx", "RHP03xx", "RHP04xx", "RHP05xx", "RHP99xx"] {
            assert!(spec.contains(prefix), "Missing diagnostic range {}", prefix);
        }
    }

    #[test]
    fn agents_md_version_stamp_and_staleness() {
        let md = generate_agents_md();
        let stamped = parse_agents_md_version(&md).expect("version stamp must parse");
        assert_eq!(stamped, env!("CARGO_PKG_VERSION"));
        assert!(!is_version_older(&stamped, env!("CARGO_PKG_VERSION")));
        assert!(is_version_older("0.1.0", "0.2.1-alpha.1"));
        assert!(is_version_older("0.2.1-alpha.1", "0.2.1"));
        assert!(!is_version_older("0.2.1", "0.2.1-alpha.1"));
    }
}
