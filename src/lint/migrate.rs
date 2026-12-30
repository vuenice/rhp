use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use regex::Regex;
use serde::Serialize;

use crate::diagnostic::{check_source, DEFAULT_MAX_ERRORS_PER_FILE};
use crate::pkg::manifest::Manifest;

use crate::lexer::facade::LEGACY_PHP_FUNCTIONS;
use crate::lexer::{Lexer, Token};
use crate::lint::param_order::{
    fix_parameter_order_detailed, ReorderedFunctionInfo,
};

/// Options for the migrate command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrateOptions {
    /// Whether to write modifications to disk (true) or check only / dry run (false).
    pub fix: bool,
    /// Target PHP version migrating from (e.g. 7 or 8). Default is 7.
    pub php_version: u32,
    /// Whether to comment out error_reporting(...) calls (true) or strip them (false). Default is true.
    pub comment_error_reporting: bool,
    /// Whether to automatically initialize rhp.toml if missing when migrating a project. Default is true.
    pub init_manifest: bool,
    /// Whether to emit real-time NDJSON stream events to stdout. Default is false.
    pub stream: bool,
    /// Whether to run the one-time syntax-change pass (`.`/`.=` -> `+`/`+=` and `->`/`?->` -> `.`/`?.`). Default is false.
    pub syntax_change: bool,
}

impl Default for MigrateOptions {
    fn default() -> Self {
        Self {
            fix: true,
            php_version: 7,
            comment_error_reporting: true,
            init_manifest: true,
            stream: false,
            syntax_change: false,
        }
    }
}

/// Result of migrating a single file.
#[derive(Debug, Clone, Serialize)]
pub struct MigrateFileResult {
    pub file_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_file_path: Option<String>,
    pub modified: bool,
    pub added_lines: Vec<String>,
    pub cookie_set_count: usize,
    pub global_replace_count: usize,
    pub dot_concat_count: usize,
    pub arrow_member_count: usize,
    pub php_tag_removed: bool,
    pub curl_migrated_count: usize,
    pub curl_multi_count: usize,
    pub heredoc_count: usize,
    pub declare_count: usize,
    pub error_reporting_count: usize,
    pub ini_set_count: usize,
    pub cast_count: usize,
    pub list_destructure_count: usize,
    pub foreach_count: usize,
    pub get_replace_count: usize,
    pub post_replace_count: usize,
    pub error_suppress_count: usize,
    pub var_dump_count: usize,
    pub strict_eq_count: usize,
    pub byte_param_count: usize,
    pub param_type_count: usize,
    pub named_arg_count: usize,
    pub param_order_count: usize,
    pub void_return_count: usize,
    pub legacy_include_count: usize,
    pub ob_rewritten_count: usize,
    pub echo_response_count: usize,
    pub rade_directive_count: usize,
    pub pdo_migrated_count: usize,
    pub function_keyword_count: usize,
    pub warnings: Vec<String>,
    #[serde(skip)]
    pub original_content: String,
    #[serde(skip)]
    pub migrated_content: String,
    #[serde(skip)]
    pub upgraded_content: String,
}

impl MigrateFileResult {
    pub fn changes_count(&self) -> usize {
        let count = (if self.php_tag_removed { 1 } else { 0 })
            + (if self.target_file_path.is_some() { 1 } else { 0 })
            + self.added_lines.len()
            + self.cookie_set_count
            + self.global_replace_count
            + self.dot_concat_count
            + self.arrow_member_count
            + self.curl_migrated_count
            + self.heredoc_count
            + self.declare_count
            + self.error_reporting_count
            + self.ini_set_count
            + self.cast_count
            + self.list_destructure_count
            + self.foreach_count
            + self.get_replace_count
            + self.post_replace_count
            + self.error_suppress_count
            + self.var_dump_count
            + self.strict_eq_count
            + self.byte_param_count
            + self.param_type_count
            + self.named_arg_count
            + self.param_order_count
            + self.void_return_count
            + self.legacy_include_count
            + self.ob_rewritten_count
            + self.echo_response_count
            + self.rade_directive_count
            + self.pdo_migrated_count
            + self.function_keyword_count;
        if self.modified && count == 0 {
            1
        } else {
            count
        }
    }
}

/// Aggregated report of migrating multiple files.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MigrateReport {
    pub files_scanned: usize,
    pub files_modified: usize,
    pub results: Vec<MigrateFileResult>,
    pub warnings: Vec<String>,
    #[serde(skip)]
    pub errors_count: usize,
}

impl MigrateReport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn to_human(&self, dry_run: bool) -> String {
        let mut out = String::new();
        out.push_str("=======================================================================\n");
        if dry_run {
            out.push_str("🔍 RHP PHP Migration Check (Dry Run - No files modified)\n");
        } else {
            out.push_str("🚀 RHP PHP Migration Tool\n");
        }
        out.push_str("=======================================================================\n");
        out.push_str(&format!("  Files Scanned:  {}\n", self.files_scanned));
        out.push_str(&format!("  Files Modified: {}\n", self.files_modified));

        if self.files_modified > 0 {
            out.push_str("\nMigrated Files:\n");
            for res in &self.results {
                if res.modified {
                    out.push_str(&format!("  • {}\n", res.file_path));
                    for line in &res.added_lines {
                        out.push_str(&format!("      + {}\n", line));
                    }
                    if res.declare_count > 0 {
                        out.push_str(&format!("      ~ {} declare() directive(s) removed\n", res.declare_count));
                    }
                    if res.error_reporting_count > 0 {
                        out.push_str(&format!("      ~ {} error_reporting(...) call(s) commented out\n", res.error_reporting_count));
                    }
                    if res.ini_set_count > 0 {
                        out.push_str(&format!("      ~ {} ini_set(...) call(s) commented out\n", res.ini_set_count));
                    }
                    if res.cast_count > 0 {
                        out.push_str(&format!("      ~ {} type cast(s) converted to functional conversion(s)\n", res.cast_count));
                    }
                    if res.list_destructure_count > 0 {
                        out.push_str(&format!("      ~ {} list(...) destructuring construct(s) converted to [...]\n", res.list_destructure_count));
                    }
                    if res.foreach_count > 0 {
                        out.push_str(&format!("      ~ {} foreach loop(s) rewritten to for-in\n", res.foreach_count));
                    }
                    if res.get_replace_count > 0 {
                        out.push_str(&format!("      ~ {} $_GET[...] access(es) replaced with Request::query(...)\n", res.get_replace_count));
                    }
                    if res.post_replace_count > 0 {
                        out.push_str(&format!("      ~ {} $_POST[...] access(es) replaced with Request::body(...)\n", res.post_replace_count));
                    }
                    if res.error_suppress_count > 0 {
                        out.push_str(&format!("      ~ {} error suppression '@' operator(s) removed\n", res.error_suppress_count));
                    }
                    if res.var_dump_count > 0 {
                        out.push_str(&format!("      ~ {} var_dump / var_export call(s) replaced with dd()\n", res.var_dump_count));
                    }
                    if res.strict_eq_count > 0 {
                        out.push_str(&format!("      ~ {} strict comparison operator(s) replaced ('===' -> '==', '!==' -> '!=')\n", res.strict_eq_count));
                    }
                    if res.byte_param_count > 0 {
                        out.push_str(&format!("      ~ {} function parameter(s) receiving binary strings updated to 'byte'\n", res.byte_param_count));
                    }
                    if res.param_type_count > 0 {
                        out.push_str(&format!("      ~ {} parameter & property type(s) migrated to colon syntax ($x: Type)\n", res.param_type_count));
                    }
                    if res.named_arg_count > 0 {
                        out.push_str(&format!("      ~ {} named argument call(s) converted to positional in proper order\n", res.named_arg_count));
                    }
                    if res.param_order_count > 0 {
                        out.push_str(&format!("      ~ {} function parameter order(s) fixed (required before optional with //before: comment)\n", res.param_order_count));
                    }
                    if res.void_return_count > 0 {
                        out.push_str(&format!("      ~ {} void return type(s) removed\n", res.void_return_count));
                    }
                    if res.legacy_include_count > 0 {
                        out.push_str(&format!("      ~ {} legacy require/include statement(s) removed\n", res.legacy_include_count));
                    }
                    if res.ob_rewritten_count > 0 {
                        out.push_str(&format!("      ~ {} output buffering (ob_*) construct(s) rewritten\n", res.ob_rewritten_count));
                    }
                    if res.echo_response_count > 0 {
                        out.push_str(&format!("      ~ {} echo statement(s) converted to Response returns\n", res.echo_response_count));
                    }
                    if let Some(target) = &res.target_file_path {
                        out.push_str(&format!("      ~ template file migrated to {}\n", target));
                    }
                    if res.rade_directive_count > 0 {
                        out.push_str(&format!("      ~ {} PHP template tag(s) transpiled to Rade directives\n", res.rade_directive_count));
                    }
                    if res.pdo_migrated_count > 0 {
                        out.push_str(&format!("      ~ {} PDO query sequence(s) migrated to DB::select()\n", res.pdo_migrated_count));
                    }
                    if res.function_keyword_count > 0 {
                        out.push_str(&format!("      ~ {} `function` keyword(s) migrated to `fun` / `fn`\n", res.function_keyword_count));
                    }
                    for w in &res.warnings {
                        out.push_str(&format!("      ⚠ {}\n", w));
                    }
                    if res.dot_concat_count > 0 {
                        out.push_str(&format!("      ~ {} dot concatenation operator(s) replaced with '+'\n", res.dot_concat_count));
                    }
                    if res.arrow_member_count > 0 {
                        out.push_str(&format!("      ~ {} arrow member-access operator(s) replaced ('->'/'?->' -> '.'/'?.')\n", res.arrow_member_count));
                    }
                    if res.cookie_set_count > 0 {
                        out.push_str(&format!("      ~ {} cookie set call(s) upgraded to Cookie::set()\n", res.cookie_set_count));
                    }
                    if res.global_replace_count > 0 {
                        out.push_str(&format!("      ~ {} $_GLOBAL / $GLOBALS replaced with original global variable(s)\n", res.global_replace_count));
                    }
                    if res.curl_migrated_count > 0 {
                        out.push_str(&format!("      ~ {} cURL call(s) upgraded to Http facade\n", res.curl_migrated_count));
                    }
                    if res.curl_multi_count > 0 {
                        out.push_str(&format!("      ! {} curl_multi_* loop(s) flagged for manual review (see https://rhp.dev/docs/reference/unsupported-php#curl-extension)\n", res.curl_multi_count));
                    }
                    if res.heredoc_count > 0 {
                        out.push_str(&format!("      ~ {} Heredoc / Nowdoc block(s) upgraded to \"\"\" or raw backticks. RHP backticks are raw text, not shell commands.\n", res.heredoc_count));
                    }
                    if res.php_tag_removed {
                        out.push_str("      ~ removed opening '<?php' and/or closing '?>' tag(s)\n");
                    }
                }
            }
        } else {
            out.push_str("\nNo PHP legacy superglobals, globals, or tags required migrating.\n");
        }

        if !self.warnings.is_empty() {
            out.push_str("\nWarnings & Review Items:\n");
            for w in &self.warnings {
                out.push_str(&format!("  ⚠ {}\n", w));
            }
        }

        out
    }
}

// Backwards-compatible aliases
pub type UpgradeOptions = MigrateOptions;
pub type UpgradeFileResult = MigrateFileResult;
pub type UpgradeReport = MigrateReport;
pub use migrate_source as upgrade_php_source;
pub use migrate_file as upgrade_php_file;
pub use migrate_path as upgrade_php_path;

/// Migrate a source string in memory with default options.
pub fn migrate_source(source: &str, file_name: &str) -> MigrateFileResult {
    migrate_source_with_options_and_context(source, file_name, MigrateOptions::default(), &HashMap::new())
}

/// Migrate a source string in memory with custom options.
pub fn migrate_source_with_options(
    source: &str,
    file_name: &str,
    options: MigrateOptions,
) -> MigrateFileResult {
    migrate_source_with_options_and_context(source, file_name, options, &HashMap::new())
}

/// Migrate a source string in memory with additional project-wide function signatures.
pub fn migrate_source_with_context(
    source: &str,
    file_name: &str,
    extra_signatures: &HashMap<String, Vec<String>>,
) -> MigrateFileResult {
    migrate_source_with_options_and_context(source, file_name, MigrateOptions::default(), extra_signatures)
}

/// Migrate a source string in memory with options and additional project-wide function signatures.
pub fn migrate_source_with_options_and_context(
    source: &str,
    file_name: &str,
    options: MigrateOptions,
    extra_signatures: &HashMap<String, Vec<String>>,
) -> MigrateFileResult {
    let mut current = source.to_string();
    let mut cookie_set_count = 0;
    let mut global_replace_count = 0;
    let mut dot_concat_count = 0;
    let mut arrow_member_count = 0;

    if options.syntax_change {
        let (after_dots, d_count) = if is_template_file_or_source(source, file_name) {
            replace_dot_operators_with_file(&current, file_name)
        } else {
            replace_dot_operators(&current)
        };
        dot_concat_count += d_count;
        current = after_dots;

        let (after_arrows, a_count) = replace_arrow_operators(&current, file_name);
        arrow_member_count += a_count;
        current = after_arrows;

        let modified = current != source;
        return MigrateFileResult {
            file_path: file_name.to_string(),
            target_file_path: None,
            modified,
            added_lines: Vec::new(),
            cookie_set_count: 0,
            global_replace_count: 0,
            dot_concat_count,
            arrow_member_count,
            php_tag_removed: false,
            curl_migrated_count: 0,
            curl_multi_count: 0,
            heredoc_count: 0,
            declare_count: 0,
            error_reporting_count: 0,
            ini_set_count: 0,
            cast_count: 0,
            list_destructure_count: 0,
            foreach_count: 0,
            get_replace_count: 0,
            post_replace_count: 0,
            error_suppress_count: 0,
            var_dump_count: 0,
            strict_eq_count: 0,
            byte_param_count: 0,
            param_type_count: 0,
            named_arg_count: 0,
            param_order_count: 0,
            void_return_count: 0,
            legacy_include_count: 0,
            ob_rewritten_count: 0,
            echo_response_count: 0,
            rade_directive_count: 0,
            pdo_migrated_count: 0,
            function_keyword_count: 0,
            warnings: Vec::new(),
            original_content: source.to_string(),
            migrated_content: current.clone(),
            upgraded_content: current,
        };
    }
    let mut curl_migrated_count = 0;
    let mut curl_multi_count = 0;
    let mut heredoc_count = 0;
    let mut declare_count = 0;
    let mut error_reporting_count = 0;
    let mut ini_set_count = 0;
    let mut cast_count = 0;
    let mut list_destructure_count = 0;
    let mut foreach_count = 0;
    let mut get_replace_count = 0;
    let mut post_replace_count = 0;
    let mut error_suppress_count = 0;
    let mut var_dump_count = 0;
    let mut strict_eq_count = 0;
    let mut param_type_count = 0;
    let mut named_arg_count = 0;
    let mut param_order_count = 0;
    let mut void_return_count = 0;
    let mut legacy_include_count = 0;
    let mut ob_rewritten_count = 0;
    let mut echo_response_count = 0;
    let mut rade_directive_count = 0;
    let mut pdo_migrated_count = 0;
    let mut function_keyword_count = 0;
    let mut warnings = Vec::new();

    // Step -0.1: Transpile PHP template tags (<?=, <?php if (...): ?>, <?php foreach (...): ?>) to Rade directives
    let (after_rade, r_count) = transpile_php_template_to_rade_with_file(&current, file_name);
    rade_directive_count += r_count;
    current = after_rade;

    // Step 0: Remove <?php from start and ?> from end
    let (after_tags, tags_removed) = remove_php_tags(&current);
    current = after_tags;

    // Step 0.0003: Migrate simple output buffering (ob_start + echo / include -> concat / View::render)
    let (after_ob, ob_count, ob_warnings) = migrate_simple_output_buffering(&current);
    ob_rewritten_count += ob_count;
    warnings.extend(ob_warnings);
    current = after_ob;

    // Step 0.0006: Replace legacy include/require statements with `use` and ensure PSR-4 `namespace`
    let (after_includes, inc_count) = replace_legacy_includes_with_use_and_namespace(&current, file_name);
    legacy_include_count += inc_count;
    current = after_includes;

    // Step 0.0009: Migrate controller / action echo to Response::html / Response::json
    let (after_resp, echo_resp_count, echo_warnings) = migrate_controller_echo(&current);
    echo_response_count += echo_resp_count;
    warnings.extend(echo_warnings);
    current = after_resp;

    // Step 0.00091: echo → print(), print → println(), Sys::echo/print/dd → Debug
    let (after_debug_io, _) = migrate_debug_output(&current);
    current = after_debug_io;

    // Step 0.00092: Replace .php and .phtml references in string literals with .rhp / .rade.rhp
    let (after_exts, _) = migrate_php_extension_strings(&current, None);
    current = after_exts;

    // Step 0.00094: Migrate stdClass / (object) casts / json_decode object mode / DB::select / array{...}
    let (after_stdclass, stdclass_report) = migrate_stdclass_and_object_shapes(&current, file_name);
    for w in &stdclass_report.warnings {
        warnings.push(w.clone());
    }
    current = after_stdclass;

    // Step 0.00095: Rewrite json_encode / json_decode / json_validate to Json::
    let (after_json, json_warnings) = migrate_json_calls(&current);
    warnings.extend(json_warnings);
    current = after_json;

    // Step 0.001: `===` / `!==` are parse errors in RHP. Rewrite them before any
    // later step parses the file. Strings and comments are left unchanged.
    let after_eq = super::replace_strict_equality_operators(&current);
    strict_eq_count += current.len() - after_eq.len();
    current = after_eq;

    // Step 0.0015: Migrate PHP stdlib calls (file_get_contents, str_replace(4), dirname,
    // header*, http_response_code, implode, strpos false-checks, preg_match)
    let (after_stdlib, stdlib_warnings) = migrate_php_stdlib_to_rhp(&current, options.php_version);
    warnings.extend(stdlib_warnings);
    current = after_stdlib;

    // Step 0.01: Strip redundant declare(...) directive statements and blocks
    let (after_declares, d_count) = strip_declare_statements(&current);
    declare_count += d_count;
    current = after_declares;

    // Step 0.02: Comment or strip legacy error_reporting(...) calls
    let (after_reporting, er_count) = if options.comment_error_reporting {
        comment_error_reporting_calls(&current)
    } else {
        strip_error_reporting(&current)
    };
    error_reporting_count += er_count;
    current = after_reporting;

    // Step 0.03: Comment legacy ini_set(...) configuration calls (// ini_set(...);)
    let (after_ini, ini_c) = comment_ini_set_calls(&current);
    ini_set_count += ini_c;
    current = after_ini;

    // Step 0.04: Replace parenthesized type casts ((int)$x, (string)$x, (float)$x, (bool)$x)
    // with functional conversions (int($x), string($x), float($x), bool($x))
    let (after_casts, c_cast_count) = replace_type_casts(&current);
    cast_count += c_cast_count;
    current = after_casts;

    // Step 0.05: Replace legacy list(...) destructuring with [...] array destructuring
    let (after_lists, l_count) = replace_list_destructuring(&current);
    list_destructure_count += l_count;
    current = after_lists;

    // Step 0.055: Rewrite foreach ($items as $x) to for ($x in $items)
    let (after_foreach, fe_count) = replace_foreach_with_for_in(&current);
    foreach_count += fe_count;
    current = after_foreach;

    // Step 0.06: Remove error suppression operator '@' (@unlink() -> unlink())
    let (after_suppress, s_count) = remove_error_suppression(&current);
    error_suppress_count += s_count;
    current = after_suppress;

    // Step 0.07: Replace $_GET[...] query array access with Request::query(...)
    let (after_get, g_count) = replace_get_array_access(&current);
    get_replace_count += g_count;
    current = after_get;

    // Step 0.08: Replace $_POST[...] body array access with Request::body(...)
    let (after_post, p_count) = replace_post_array_access(&current);
    post_replace_count += p_count;
    current = after_post;

    // Step 0.09: Replace var_dump(...) and var_export(...) with dd(...)
    let (after_dump, vd_count) = replace_var_dump_and_export(&current);
    var_dump_count += vd_count;
    current = after_dump;

    // Step 0.1: Heredoc becomes """, nowdoc becomes raw backticks, shell backticks are not commands
    let (after_heredocs, h_count) = upgrade_heredoc_blocks(&current);
    heredoc_count += h_count;
    current = after_heredocs;

    // Step 0.5: Upgrade cURL functions to Http facade and flag curl_multi_*
    let (after_curl, c_migrated, c_multi) = upgrade_curl_calls(&current);
    curl_migrated_count += c_migrated;
    curl_multi_count += c_multi;
    current = after_curl;

    // Step 0.52: Migrate legacy PDO prepared queries to DB::select(...)
    let (after_pdo, pdo_count) = migrate_pdo_queries(&current);
    pdo_migrated_count += pdo_count;
    current = after_pdo;

    // Step 1: Replace $_GLOBAL and $GLOBALS with original global values
    let (after_globals, g_count) = replace_globals(&current);
    global_replace_count += g_count;
    current = after_globals;

    // Step 2: Upgrade cookie sets to Cookie::set(...) and session sets to Session::set(...)
    let (after_cookies, c_count) = upgrade_cookie_sets(&current);
    cookie_set_count += c_count;
    current = after_cookies;

    let (after_sessions, s_count) = upgrade_session_sets(&current);
    cookie_set_count += s_count;
    current = after_sessions;

    // Step 3: Dot concatenation (`.` / `.=`) is handled by one-time `rhp migrate --syntax-change`.
    // In idempotent `rhp migrate` mode, `.` is preserved as the member-access operator.
    let _ = dot_concat_count;

    // Step 4: Detect used superglobals outside comments/strings and add extra lines
    let (after_lines, added_lines) = add_superglobal_declarations(&current);
    current = after_lines;

    // Step 4.5: Migrate PHP parameter and property types from prefix syntax (Type $x) to colon syntax ($x: Type)
    let (after_params, p_type_count) = migrate_php_parameter_and_property_types(&current);
    param_type_count += p_type_count;
    current = after_params;

    // Step 4.6: Replace `function` keyword with `fun` (declarations/methods/imports) and `fn` (closures, stripping `use (...)`)
    let (after_fun_kw, fk_count, fk_warnings) = migrate_function_keyword(&current);
    function_keyword_count += fk_count;
    warnings.extend(fk_warnings);
    current = after_fun_kw;

    // Step 4.7: Replace return type operator `:` with `->` in fun/function/fn headers
    let (after_ret_arrow, _ret_count) = migrate_return_type_operator(&current);
    current = after_ret_arrow;

    // Step 5: Detect non-UTF-8 strings and update function parameters receiving them to 'byte'
    let (after_bytes, byte_param_count) = upgrade_binary_string_arguments(&current);
    current = after_bytes;

    if options.php_version >= 8 {
        // Step 6: When PHP version is 8, rewrite named arguments to `'name' => value`.
        // Parameter declarations are NOT reordered.
        let (after_named, n_count) = migrate_named_arguments_with_context(&current, extra_signatures);
        named_arg_count += n_count;
        current = after_named;
    } else {
        // Step 6 & 7: When PHP version is < 8:
        // 1. Automatically fix function parameter orders in declarations (required before optional)
        //    and add `//before: <old_sig>` comment above each reordered declaration.
        let (after_params, p_count, reordered_fns) = fix_parameter_order_detailed(&current, true);
        param_order_count += p_count;
        current = after_params;

        // 2. Swap arguments at normal positional call sites and warn on tricky call sites
        let (after_pos, p_warnings, _swapped_c) =
            swap_positional_calls_and_warn_tricky(&current, &reordered_fns);
        current = after_pos;
        warnings.extend(p_warnings);

        // 3. Rewrite named arguments from `name: value` to `'name' => value`, keeping source order
        let (after_named, n_count) = migrate_named_arguments_with_context(&current, extra_signatures);
        named_arg_count += n_count;
        current = after_named;
    }

    let (after_void, v_count) = remove_explicit_void_returns(&current);
    void_return_count += v_count;
    current = after_void;

    warnings.extend(check_rune_and_ctype_usage(&current));
    warnings.extend(scan_for_unsupported_php_features(&current, file_name));

    let is_template_target = file_name.ends_with(".phtml")
        || file_name.ends_with(".blade.php")
        || (file_name.ends_with(".php") && (is_php_view_template(source, file_name) || is_template_source(source)))
        || (file_name.ends_with(".rhp") && !file_name.ends_with(".rade.rhp") && (is_php_view_template(source, file_name) || is_template_source(source)));
    let target_file_path = if is_template_target {
        Some(compute_target_template_path(Path::new(file_name)).display().to_string())
    } else {
        None
    };

    let modified = current != source || target_file_path.is_some();

    MigrateFileResult {
        file_path: file_name.to_string(),
        target_file_path,
        modified,
        added_lines,
        cookie_set_count,
        global_replace_count,
        dot_concat_count,
        arrow_member_count,
        php_tag_removed: tags_removed,
        curl_migrated_count,
        curl_multi_count,
        heredoc_count,
        declare_count,
        error_reporting_count,
        ini_set_count,
        cast_count,
        list_destructure_count,
        foreach_count,
        get_replace_count,
        post_replace_count,
        error_suppress_count,
        var_dump_count,
        strict_eq_count,
        byte_param_count,
        param_type_count,
        named_arg_count,
        param_order_count,
        void_return_count,
        legacy_include_count,
        ob_rewritten_count,
        echo_response_count,
        rade_directive_count,
        pdo_migrated_count,
        function_keyword_count,
        warnings,
        original_content: source.to_string(),
        migrated_content: current.clone(),
        upgraded_content: current,
    }
}

/// Migrate a single file on disk with additional known function signatures.
pub fn migrate_file_with_signatures(
    path: &Path,
    options: MigrateOptions,
    signatures: &HashMap<String, Vec<String>>,
) -> io::Result<MigrateFileResult> {
    let source = fs::read_to_string(path)?;
    let file_path = path.display().to_string();
    match detect_syntax_change_state(&source, &file_path) {
        SyntaxChangeState::AlreadyApplied if options.syntax_change => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "Syntax change migration has already been applied in '{}' (found '.' / '?.' member access). Aborting.",
                    file_path
                ),
            ));
        }
        SyntaxChangeState::PendingArrow if !options.syntax_change => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "Found legacy '->' / '?->' operators in '{}'. Run 'rhp migrate --syntax-change' first.",
                    file_path
                ),
            ));
        }
        _ => {}
    }
    let result = migrate_source_with_options_and_context(&source, &file_path, options, signatures);

    if result.modified && options.fix {
        if let Some(target_path_str) = &result.target_file_path {
            let target_path = Path::new(target_path_str);
            fs::write(target_path, &result.migrated_content)?;
            let _ = fs::remove_file(path);
        } else {
            fs::write(path, &result.migrated_content)?;
        }
    }

    Ok(result)
}

/// Migrate a single file on disk.
pub fn migrate_file(path: &Path, options: MigrateOptions) -> io::Result<MigrateFileResult> {
    migrate_file_with_signatures(path, options, &HashMap::new())
}

/// Emit single-line unbuffered NDJSON event to stdout and flush.
pub fn emit_stream_event<T: Serialize>(event: &T) {
    if let Ok(json_str) = serde_json::to_string(event) {
        let stdout = std::io::stdout();
        let mut handle = stdout.lock();
        let _ = writeln!(handle, "{}", json_str);
        let _ = handle.flush();
    }
}

/// Format relative path cleanly (e.g. content/about-us.phtml).
pub fn format_relative_file_path(path: &Path, base: &Path) -> String {
    let s = if let Ok(stripped) = path.strip_prefix(base) {
        stripped.to_string_lossy().to_string()
    } else if let Ok(abs_base) = fs::canonicalize(base) {
        if let Ok(abs_path) = fs::canonicalize(path) {
            if let Ok(stripped) = abs_path.strip_prefix(&abs_base) {
                stripped.to_string_lossy().to_string()
            } else {
                path.to_string_lossy().to_string()
            }
        } else {
            path.to_string_lossy().to_string()
        }
    } else {
        path.to_string_lossy().to_string()
    };

    let norm = s.replace('\\', "/");
    let trimmed = norm.strip_prefix("./").unwrap_or(&norm);
    trimmed.to_string()
}

/// Item tracked during project migration.
#[derive(Debug, Clone)]
pub struct ProjectItem {
    pub path: PathBuf,
    pub file_name: String,
    pub original_content: String,
    pub current_content: String,
    pub added_lines: Vec<String>,
    pub cookie_set_count: usize,
    pub global_replace_count: usize,
    pub dot_concat_count: usize,
    pub arrow_member_count: usize,
    pub php_tag_removed: bool,
    pub curl_migrated_count: usize,
    pub curl_multi_count: usize,
    pub heredoc_count: usize,
    pub declare_count: usize,
    pub error_reporting_count: usize,
    pub ini_set_count: usize,
    pub cast_count: usize,
    pub list_destructure_count: usize,
    pub foreach_count: usize,
    pub get_replace_count: usize,
    pub post_replace_count: usize,
    pub error_suppress_count: usize,
    pub var_dump_count: usize,
    pub strict_eq_count: usize,
    pub byte_param_count: usize,
    pub param_type_count: usize,
    pub named_arg_count: usize,
    pub param_order_count: usize,
    pub void_return_count: usize,
    pub legacy_include_count: usize,
    pub ob_rewritten_count: usize,
    pub echo_response_count: usize,
    pub rade_directive_count: usize,
    pub pdo_migrated_count: usize,
    pub function_keyword_count: usize,
    pub warnings: Vec<String>,
    pub target_path: Option<PathBuf>,
}

impl ProjectItem {
    pub fn changes_count(&self) -> usize {
        let count = (if self.php_tag_removed { 1 } else { 0 })
            + (if self.target_path.is_some() { 1 } else { 0 })
            + self.added_lines.len()
            + self.cookie_set_count
            + self.global_replace_count
            + self.dot_concat_count
            + self.arrow_member_count
            + self.curl_migrated_count
            + self.heredoc_count
            + self.declare_count
            + self.error_reporting_count
            + self.ini_set_count
            + self.cast_count
            + self.list_destructure_count
            + self.foreach_count
            + self.get_replace_count
            + self.post_replace_count
            + self.error_suppress_count
            + self.var_dump_count
            + self.strict_eq_count
            + self.byte_param_count
            + self.param_type_count
            + self.named_arg_count
            + self.param_order_count
            + self.void_return_count
            + self.legacy_include_count
            + self.ob_rewritten_count
            + self.echo_response_count
            + self.rade_directive_count
            + self.pdo_migrated_count
            + self.function_keyword_count;
        if self.current_content != self.original_content && count == 0 {
            1
        } else {
            count
        }
    }
}

/// Compute dependency order of files from their paths and contents for Phase 2 compiler verification.
pub fn compute_dependency_order_from_paths_and_content(
    files: &[(&Path, &str)],
    base_dir: &Path,
) -> Vec<usize> {
    let n = files.len();
    if n <= 1 {
        return (0..n).collect();
    }

    let mut item_required: Vec<HashSet<String>> = Vec::with_capacity(n);
    let mut symbol_to_providers: HashMap<String, Vec<usize>> = HashMap::new();

    for (idx, &(path, content)) in files.iter().enumerate() {
        let (provided, required) = extract_provided_and_required_symbols(content, path, base_dir);
        for sym in provided {
            symbol_to_providers.entry(sym).or_default().push(idx);
        }
        item_required.push(required);
    }

    let mut adj: Vec<HashSet<usize>> = vec![HashSet::new(); n];
    let mut in_degree: Vec<usize> = vec![0; n];

    for (idx, reqs) in item_required.iter().enumerate() {
        for req in reqs {
            if let Some(providers) = symbol_to_providers.get(req) {
                for &provider_idx in providers {
                    if provider_idx != idx {
                        if adj[provider_idx].insert(idx) {
                            in_degree[idx] += 1;
                        }
                    }
                }
            }
        }
    }

    let mut ready: Vec<usize> = (0..n).filter(|&i| in_degree[i] == 0).collect();
    ready.sort_by_key(|&i| format_relative_file_path(files[i].0, base_dir));

    let mut order = Vec::with_capacity(n);
    while !ready.is_empty() {
        let u = ready.remove(0);
        order.push(u);
        for &v in &adj[u] {
            in_degree[v] = in_degree[v].saturating_sub(1);
            if in_degree[v] == 0 {
                ready.push(v);
                ready.sort_by_key(|&idx| format_relative_file_path(files[idx].0, base_dir));
            }
        }
    }

    if order.len() < n {
        let mut remaining: Vec<usize> = (0..n).filter(|i| !order.contains(i)).collect();
        remaining.sort_by_key(|&i| format_relative_file_path(files[i].0, base_dir));
        order.extend(remaining);
    }

    order
}

/// Compute dependency order of items for Phase 2 compiler verification.
pub fn compute_file_dependency_order(items: &[ProjectItem], base_dir: &Path) -> Vec<usize> {
    let files: Vec<(&Path, &str)> = items
        .iter()
        .map(|it| (it.path.as_path(), it.current_content.as_str()))
        .collect();
    compute_dependency_order_from_paths_and_content(&files, base_dir)
}

fn extract_provided_and_required_symbols(
    content: &str,
    path: &Path,
    base_dir: &Path,
) -> (HashSet<String>, HashSet<String>) {
    let mut provided = HashSet::new();
    let mut required = HashSet::new();

    let rel_path = format_relative_file_path(path, base_dir);
    provided.insert(rel_path.clone());
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        provided.insert(stem.to_string());
    }
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        provided.insert(name.to_string());
    }

    let mask = build_code_mask(content);

    let re_ns = Regex::new(r"(?:\b|^)namespace\s+([a-zA-Z_\x80-\xff][a-zA-Z0-9_\x80-\xff\\]*)\s*;").unwrap();
    let mut current_ns = String::new();
    for caps in re_ns.captures_iter(content) {
        if let Some(mat) = caps.get(0) {
            if mask[mat.start()] {
                current_ns = caps.get(1).unwrap().as_str().trim_matches('\\').to_string();
                break;
            }
        }
    }

    let re_decl = Regex::new(r"(?:\b|^)(?:abstract\s+|final\s+)?(?:class|interface|trait|enum)\s+([a-zA-Z_\x80-\xff][a-zA-Z0-9_\x80-\xff]*)").unwrap();
    for caps in re_decl.captures_iter(content) {
        if let Some(mat) = caps.get(0) {
            if mask[mat.start()] {
                let name = caps.get(1).unwrap().as_str();
                provided.insert(name.to_string());
                if !current_ns.is_empty() {
                    let fq = format!("{}\\{}", current_ns, name);
                    provided.insert(fq.clone());
                    provided.insert(format!("\\{}", fq));
                }
            }
        }
    }

    let re_use = Regex::new(r"(?:\b|^)use\s+([a-zA-Z_\x80-\xff][a-zA-Z0-9_\x80-\xff\\]+)\s*;").unwrap();
    for caps in re_use.captures_iter(content) {
        if let Some(mat) = caps.get(0) {
            if mask[mat.start()] {
                let full = caps.get(1).unwrap().as_str().trim_matches('\\');
                required.insert(full.to_string());
                if let Some(short) = full.split('\\').last() {
                    required.insert(short.to_string());
                }
            }
        }
    }

    let re_extends = Regex::new(r"\bextends\s+([a-zA-Z_\x80-\xff][a-zA-Z0-9_\x80-\xff\\]*)").unwrap();
    for caps in re_extends.captures_iter(content) {
        if let Some(mat) = caps.get(0) {
            if mask[mat.start()] {
                let parent = caps.get(1).unwrap().as_str().trim_matches('\\');
                required.insert(parent.to_string());
                if let Some(short) = parent.split('\\').last() {
                    required.insert(short.to_string());
                }
            }
        }
    }

    let re_implements = Regex::new(r"\bimplements\s+([^;{]+)").unwrap();
    for caps in re_implements.captures_iter(content) {
        if let Some(mat) = caps.get(0) {
            if mask[mat.start()] {
                let list = caps.get(1).unwrap().as_str();
                for iface in list.split(',') {
                    let clean = iface.trim().trim_matches('\\');
                    if !clean.is_empty() {
                        required.insert(clean.to_string());
                        if let Some(short) = clean.split('\\').last() {
                            required.insert(short.to_string());
                        }
                    }
                }
            }
        }
    }

    let re_include = Regex::new(r#"\b(?:include|require|include_once|require_once)\s*\(?\s*['"]([^'"]+)['"]"#).unwrap();
    for caps in re_include.captures_iter(content) {
        if let Some(mat) = caps.get(0) {
            if mask[mat.start()] {
                let file = caps.get(1).unwrap().as_str();
                required.insert(file.to_string());
                if let Some(stem) = Path::new(file).file_stem().and_then(|s| s.to_str()) {
                    required.insert(stem.to_string());
                }
                if let Some(name) = Path::new(file).file_name().and_then(|s| s.to_str()) {
                    required.insert(name.to_string());
                }
            }
        }
    }

    let re_new = Regex::new(r"\bnew\s+([a-zA-Z_\x80-\xff][a-zA-Z0-9_\x80-\xff\\]*)\b").unwrap();
    for caps in re_new.captures_iter(content) {
        if let Some(mat) = caps.get(0) {
            if mask[mat.start()] {
                let cls = caps.get(1).unwrap().as_str().trim_matches('\\');
                if !is_builtin_or_ignored(cls) {
                    required.insert(cls.to_string());
                    if let Some(short) = cls.split('\\').last() {
                        required.insert(short.to_string());
                    }
                }
            }
        }
    }

    let re_static = Regex::new(r"\b([a-zA-Z_\x80-\xff][a-zA-Z0-9_\x80-\xff\\]*)::").unwrap();
    for caps in re_static.captures_iter(content) {
        if let Some(mat) = caps.get(0) {
            if mask[mat.start()] {
                let cls = caps.get(1).unwrap().as_str().trim_matches('\\');
                if !is_builtin_or_ignored(cls) {
                    required.insert(cls.to_string());
                    if let Some(short) = cls.split('\\').last() {
                        required.insert(short.to_string());
                    }
                }
            }
        }
    }

    (provided, required)
}

fn is_builtin_or_ignored(name: &str) -> bool {
    matches!(
        name,
        "self"
            | "static"
            | "parent"
            | "Request"
            | "Response"
            | "Cookie"
            | "Session"
            | "DB"
            | "ADB"
            | "Http"
            | "HTTP"
            | "AHttp"
            | "AHTTP"
            | "Log"
            | "File"
            | "AFile"
            | "Json"
            | "Sys"
            | "phpFun"
            | "Weak"
            | "Duration"
            | "Time"
            | "Uniq"
            | "Crypt"
            | "Html"
            | "Regex"
            | "Glob"
            | "Reflect"
            | "Memory"
            | "Fiber"
            | "Trace"
            | "Telemetry"
            | "PDO"
            | "Exception"
            | "Error"
    )
}

/// Migrate a path (either a single file or a directory recursively).
pub fn migrate_path(target: &Path, options: MigrateOptions) -> io::Result<MigrateReport> {
    let mut report = MigrateReport::new();

    if target.is_file() {
        if options.stream {
            emit_stream_event(&serde_json::json!({
                "phase": "project_regex",
                "event": "start",
                "total_files": 1
            }));
        }

        let res = migrate_file(target, options)?;
        report.files_scanned += 1;
        if res.modified {
            report.files_modified += 1;
        }
        for w in &res.warnings {
            report.warnings.push(w.clone());
        }

        if options.stream {
            let rel_path = format_relative_file_path(target, target.parent().unwrap_or(Path::new(".")));
            if res.modified {
                emit_stream_event(&serde_json::json!({
                    "phase": "project_regex",
                    "event": "file_modified",
                    "file": rel_path,
                    "changes_count": res.changes_count()
                }));
            }
            let modified_count = if res.modified { 1 } else { 0 };
            emit_stream_event(&serde_json::json!({
                "phase": "project_regex",
                "event": "complete",
                "files_modified": modified_count,
                "modified_count": modified_count
            }));

            // Phase 2
            let is_template = rel_path.ends_with(".rade.rhp")
                || rel_path.ends_with(".blade.php")
                || rel_path.ends_with(".rade")
                || rel_path.ends_with(".phtml")
                || is_php_view_template(&res.migrated_content, &rel_path)
                || is_template_source(&res.migrated_content);

            let (migrated_ok, file_errors, file_warnings) = emit_migrate_file_verify_events(
                &rel_path,
                &res.migrated_content,
                &res.warnings,
                is_template,
                1,
                1,
            );
            report.errors_count = file_errors;

            emit_stream_event(&serde_json::json!({
                "phase": "all_done",
                "event": "complete",
                "files_scanned": report.files_scanned,
                "files_modified": report.files_modified,
                "errors": file_errors,
                "warnings": file_warnings,
                "summary": {
                    "migrated": if migrated_ok { 1 } else { 0 },
                    "warnings": if migrated_ok { 0 } else { 1 },
                    "files_scanned": report.files_scanned,
                    "files_modified": report.files_modified,
                    "errors": file_errors,
                    "warnings_count": file_warnings
                }
            }));
        }

        report.results.push(res);
        return Ok(report);
    }

    if target.is_dir() {
        migrate_project_in_stages(target, options, &mut report)?;
    }

    Ok(report)
}

/// Migrate an entire project directory using a deterministic, multi-stage, in-memory pipeline.
///
/// The steps are strictly ordered so syntactic rewrites never collide with one another
/// (for example: parameter `: Type`, return type `-> Type`, named arguments `name: val`,
/// dot concatenation `.` / `.=`, and heredoc/nowdoc/backtick string conversions):
///
/// - **Phase 0 (Manifest)**: Auto-initializes `rhp.toml` with PSR-4 autoloading if missing.
/// - **Phase 1 (Discovery)**: Recursively collects all `.php`, `.phtml`, `.blade.php`, `.rhp`,
///   and `.rade.rhp` files (skipping `target/`, `.git/`, `vendor/`, `node_modules/`).
/// - **Phase 2 (Load & Upfront Rename)**: Loads files into memory and renames `.php` -> `.rhp`
///   and template files -> `.rade.rhp` before any code transformations.
/// - **Phase 3 — Stage 1 (Signatures & Declarations Across All Files)**:
///   1. Transpile PHP template tags (`<?=`, `<?php if (...): ?>`) to Rade directives.
///   2. Strip `<?php` / `?>` tags.
///   3. Rewrite parameter & property types (`Type $x` -> `$x: Type`) via lexer tokens.
///      *(Runs before return-type/named-arg passes so parameter `:` is confined to `(...)`.)*
///   4. Rewrite prefix nullable types (`?Type` -> `Type?`) via lexer tokens.
///   5. *(Planned return-type `:` -> `->` pass belongs here: after param/nullable rewrites
///      and before AST-based parameter reordering / void-return removal, matching only `:`
///      immediately after `)` or `use (...)` in `function`/`fn` headers so it never
///      collides with `$x: Type`, `?:` ternaries, or `name: val`.)*
///   6. Infer `byte` parameter hints for binary string arguments.
///   7. Reorder function/method parameters (required before optional) via AST parser.
///   8. Remove explicit `: void` / `-> void` return types via AST parser.
///   9. Extract normalized project-wide `global_signatures` registry.
/// - **Phase 4 — Stage 2 (Cross-File Call Sites & Built-in Facades)**:
///   1. Swap positional arguments at call sites for functions reordered in Stage 1.
///   2. Rewrite PHP 8 named arguments (`name: val` -> `'name' => val`) using `global_signatures`
///      *(runs after Stage 1 signatures so `:` in declarations is already settled)*.
///   3. Rewrite output buffering (`ob_start`), legacy `include`/`require` -> `use`/`namespace`,
///      controller `echo` -> `Response`, `echo`/`print` -> `print()`/`println()`, `.php` string
///      extensions, `json_*` -> `Json::`, cURL -> `Http::`, PDO -> `DB::`, `var_dump` -> `dd()`.
/// - **Phase 5 — Stage 3 (Operators, Control Flow, Strings & Superglobals)**:
///   1. Rewrite `===`/`!==` -> `==`/`!=`, strip `declare(...)`, convert `(type)$x` casts,
///      `list(...)` -> `[...]`, `foreach` -> `for-in`, strip `@` error suppression.
///   2. Rewrite `$_GET`/`$_POST`/`$GLOBALS`, `setcookie`/`$_SESSION`.
///   3. Replace dot concatenation (`.` / `.=` -> `+` / `+=`) via lexer/mask.
///      *(Runs after signatures, calls, and `->` object/return-type syntax are settled, and
///      before heredoc/backtick string delimiter rewrites.)*
///   4. Add superglobal declarations (`$_SERVER`, etc.) if referenced.
///   5. Convert heredocs (`<<<EOD` -> `"""`), nowdocs (`<<<'EOD'` -> `` `...` ``), and
///      legacy shell backticks (`` `cmd` `` -> `"cmd"` with warning).
///      *(Runs last among syntax rewrites so newly introduced `"""` / `` `...` `` / quotes
///      are never misparsed by earlier dot or signature passes.)*
///   6. Emit non-blocking warnings for `rune`/`ctype` and unsupported PHP features.
/// - **Phase 6 — Stage 4 (Legacy Runtime Config)**:
///   Comment out `ini_set(...)` and comment/strip `error_reporting(...)`.
/// - **Phase 7 — Stage 5 (Disk Write & Optional Streaming Verification)**:
///   Write modified files to disk (when `--write` is enabled) and optionally stream
///   dependency-ordered compiler diagnostics (`--stream`).
pub fn migrate_project_in_stages(
    dir: &Path,
    options: MigrateOptions,
    report: &mut MigrateReport,
) -> io::Result<()> {
    // Phase 0: Manifest auto-initialization for new projects
    if options.init_manifest {
        match ensure_project_manifest(dir, options.fix) {
            Ok((created, Some(msg))) => {
                if created {
                    report.warnings.push(msg);
                }
            }
            Ok(_) => {}
            Err(e) => {
                report.warnings.push(format!("[Manifest Warning] Failed to initialize rhp.toml: {}. Continuing.", e));
            }
        }
    }

    // Phase 1: Collect all files to migrate
    let mut file_paths = Vec::new();
    collect_project_files_recursive(dir, &mut file_paths, report);

    if file_paths.is_empty() {
        if options.stream {
            emit_stream_event(&serde_json::json!({
                "phase": "project_regex",
                "event": "start",
                "total_files": 0
            }));
            emit_stream_event(&serde_json::json!({
                "phase": "project_regex",
                "event": "complete",
                "files_modified": 0
            }));
            emit_stream_event(&serde_json::json!({
                "phase": "all_done",
                "event": "complete",
                "files_scanned": 0,
                "files_modified": 0,
                "errors": 0,
                "warnings": 0,
                "summary": {
                    "migrated": 0,
                    "warnings": 0,
                    "files_scanned": 0,
                    "files_modified": 0,
                    "errors": 0,
                    "warnings_count": 0
                }
            }));
        }
        return Ok(());
    }

    if options.stream {
        emit_stream_event(&serde_json::json!({
            "phase": "project_regex",
            "event": "start",
            "total_files": file_paths.len()
        }));
    }

    // Phase 1.5: Read files and validate --syntax-change state before any renames or writes
    let mut loaded_files: Vec<(PathBuf, String)> = Vec::with_capacity(file_paths.len());
    for p in file_paths {
        match fs::read_to_string(&p) {
            Ok(content) => {
                let file_name = p.display().to_string();
                match detect_syntax_change_state(&content, &file_name) {
                    SyntaxChangeState::AlreadyApplied if options.syntax_change => {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            format!(
                                "Syntax change migration has already been applied in '{}' (found '.' / '?.' member access). Aborting.",
                                file_name
                            ),
                        ));
                    }
                    SyntaxChangeState::PendingArrow if !options.syntax_change => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!(
                                "Found legacy '->' / '?->' operators in '{}'. Run 'rhp migrate --syntax-change' first.",
                                file_name
                            ),
                        ));
                    }
                    _ => {}
                }
                loaded_files.push((p, content));
            }
            Err(e) => {
                report.warnings.push(format!("[I/O Warning] Could not read '{}': {}. Skipping.", p.display(), e));
            }
        }
    }

    // One-time `--syntax-change` mode: only convert `.`/`.=` -> `+`/`+=` and `->`/`?->` -> `.`/`?.`
    if options.syntax_change {
        for (p, content) in loaded_files {
            let file_name = p.display().to_string();
            let res = migrate_source_with_options_and_context(
                &content,
                &file_name,
                options,
                &HashMap::new(),
            );
            report.files_scanned += 1;
            if res.modified {
                report.files_modified += 1;
                if options.fix {
                    if let Err(e) = fs::write(&p, &res.migrated_content) {
                        report.warnings.push(format!(
                            "[I/O Error] Could not write '{}': {}. Skipping save.",
                            p.display(),
                            e
                        ));
                    }
                }
                if options.stream {
                    let rel_path = format_relative_file_path(&p, dir);
                    emit_stream_event(&serde_json::json!({
                        "phase": "project_regex",
                        "event": "file_modified",
                        "file": rel_path,
                        "changes_count": res.changes_count()
                    }));
                }
            }
            report.results.push(res);
        }
        if options.stream {
            emit_stream_event(&serde_json::json!({
                "phase": "project_regex",
                "event": "complete",
                "files_modified": report.files_modified,
                "modified_count": report.files_modified
            }));
        }
        return Ok(());
    }

    // Phase 2: In-memory file loading & upfront bulk rename before performing bulk changes
    let mut items: Vec<ProjectItem> = Vec::with_capacity(loaded_files.len());
    for (p, content) in loaded_files {
        let file_name = p.display().to_string();
        let is_template_target = file_name.ends_with(".phtml")
            || file_name.ends_with(".blade.php")
            || (file_name.ends_with(".php") && (is_php_view_template(&content, &file_name) || is_template_source(&content)))
            || (file_name.ends_with(".rhp") && !file_name.ends_with(".rade.rhp") && (is_php_view_template(&content, &file_name) || is_template_source(&content)));

        let target_path = if is_template_target {
            Some(compute_target_template_path(&p))
        } else if file_name.ends_with(".php") {
            Some(p.with_extension("rhp"))
        } else {
            None
        };

        // Upfront bulk rename before performing any bulk code changes
        if options.fix {
            if let Some(target) = &target_path {
                if target != &p {
                    if let Err(e) = fs::rename(&p, target) {
                        if let Ok(_) = fs::copy(&p, target) {
                            let _ = fs::remove_file(&p);
                        } else {
                            report.warnings.push(format!("[Rename Warning] Failed to rename '{}' to '{}': {}. Continuing.", p.display(), target.display(), e));
                        }
                    }
                }
            }
        }

        items.push(ProjectItem {
            path: p,
            file_name,
            original_content: content.clone(),
            current_content: content,
            added_lines: Vec::new(),
            cookie_set_count: 0,
            global_replace_count: 0,
            dot_concat_count: 0,
            arrow_member_count: 0,
                    php_tag_removed: false,
                    curl_migrated_count: 0,
                    curl_multi_count: 0,
                    heredoc_count: 0,
                    declare_count: 0,
                    error_reporting_count: 0,
                    ini_set_count: 0,
                    cast_count: 0,
                    list_destructure_count: 0,
                    foreach_count: 0,
                    get_replace_count: 0,
                    post_replace_count: 0,
                    error_suppress_count: 0,
                    var_dump_count: 0,
                    strict_eq_count: 0,
                    byte_param_count: 0,
                    param_type_count: 0,
                    named_arg_count: 0,
                    param_order_count: 0,
                    void_return_count: 0,
                    legacy_include_count: 0,
                    ob_rewritten_count: 0,
                    echo_response_count: 0,
                    rade_directive_count: 0,
                    pdo_migrated_count: 0,
                    function_keyword_count: 0,
                    warnings: Vec::new(),
                    target_path,
        });
    }

    // Phase 3: Stage 1 - Change ALL function signatures at once in starting across the entire project
    let mut global_signatures: HashMap<String, Vec<String>> = HashMap::new();
    let mut global_reordered_fns: Vec<ReorderedFunctionInfo> = Vec::new();

    for item in &mut items {
        // Transpile template tags
        let (after_rade, r_count) = transpile_php_template_to_rade_with_file(&item.current_content, &item.file_name);
        item.rade_directive_count += r_count;
        item.current_content = after_rade;

        // Remove PHP tags
        let (after_tags, tags_removed) = remove_php_tags(&item.current_content);
        item.php_tag_removed = tags_removed;
        item.current_content = after_tags;

        // Parameter & property types ($x: Type)
        let (after_params, p_type_count) = migrate_php_parameter_and_property_types(&item.current_content);
        item.param_type_count += p_type_count;
        item.current_content = after_params;

        // Replace `function` keyword with `fun` / `fn` (stripping `use (...)`)
        let (after_fun_kw, fk_count, fk_warnings) = migrate_function_keyword(&item.current_content);
        item.function_keyword_count += fk_count;
        item.warnings.extend(fk_warnings);
        item.current_content = after_fun_kw;

        // Return type `:` -> `->` in fun/function/fn headers
        let (after_ret_arrow, _ret_count) = migrate_return_type_operator(&item.current_content);
        item.current_content = after_ret_arrow;

        // Binary string parameter hints (byte)
        let (after_bytes, byte_c) = upgrade_binary_string_arguments(&item.current_content);
        item.byte_param_count += byte_c;
        item.current_content = after_bytes;

        // Reorder function parameters (required before optional)
        if options.php_version < 8 {
            let (after_order, p_count, reordered_fns) = fix_parameter_order_detailed(&item.current_content, true);
            item.param_order_count += p_count;
            item.current_content = after_order;
            global_reordered_fns.extend(reordered_fns);
        }

        // Void return removal
        let (after_void, v_count) = remove_explicit_void_returns(&item.current_content);
        item.void_return_count += v_count;
        item.current_content = after_void;

        // Extract normalized function and method signatures for project-wide registry
        let sigs = extract_function_signatures(&item.current_content);
        global_signatures.extend(sigs);
    }

    let project_view_targets: std::collections::HashSet<String> = items
        .iter()
        .filter(|it| {
            it.target_path
                .as_ref()
                .and_then(|tp| tp.to_str())
                .map_or(false, |s| s.ends_with(".rade.rhp"))
        })
        .flat_map(|it| {
            let p = Path::new(&it.file_name);
            let rel = format_relative_file_path(p, dir);
            let base = p.file_name().and_then(|f| f.to_str()).unwrap_or("").to_string();
            [rel, base]
        })
        .filter(|s| !s.is_empty())
        .collect();

    // Phase 4: Stage 2 - Function Call Patterns & Built-in Facades across ALL files
    for item in &mut items {
        // Swap positional arguments at call sites matching global reordered functions
        if options.php_version < 8 {
            let (after_pos, p_warnings, _swapped_c) =
                swap_positional_calls_and_warn_tricky(&item.current_content, &global_reordered_fns);
            item.current_content = after_pos;
            item.warnings.extend(p_warnings);
        }

        // Migrate named arguments using the global signatures
        let (after_named, n_count) =
            migrate_named_arguments_with_context(&item.current_content, &global_signatures);
        item.named_arg_count += n_count;
        item.current_content = after_named;

        // Simple output buffering
        let (after_ob, ob_count, ob_warnings) = migrate_simple_output_buffering(&item.current_content);
        item.ob_rewritten_count += ob_count;
        item.warnings.extend(ob_warnings);
        item.current_content = after_ob;

        // Legacy includes to use & namespace
        let (after_inc, inc_count) =
            replace_legacy_includes_with_use_and_namespace(&item.current_content, &item.file_name);
        item.legacy_include_count += inc_count;
        item.current_content = after_inc;

        // Controller echo
        let (after_resp, echo_c, echo_w) = migrate_controller_echo(&item.current_content);
        item.echo_response_count += echo_c;
        item.warnings.extend(echo_w);
        item.current_content = after_resp;

        let (after_debug_io, _) = migrate_debug_output(&item.current_content);
        item.current_content = after_debug_io;

        // Replace .php and .phtml references in string literals with .rhp / .rade.rhp
        let (after_exts, _) = migrate_php_extension_strings(&item.current_content, Some(&project_view_targets));
        item.current_content = after_exts;

        // Json calls
        let (after_json, json_w) = migrate_json_calls(&item.current_content);
        item.warnings.extend(json_w);
        item.current_content = after_json;

        // cURL calls
        let (after_curl, c_migrated, c_multi) = upgrade_curl_calls(&item.current_content);
        item.curl_migrated_count += c_migrated;
        item.curl_multi_count += c_multi;
        item.current_content = after_curl;

        // PDO prepared queries -> DB::select
        let (after_pdo, pdo_c) = migrate_pdo_queries(&item.current_content);
        item.pdo_migrated_count += pdo_c;
        item.current_content = after_pdo;

        // var_dump / var_export -> dd()
        let (after_dump, vd_count) = replace_var_dump_and_export(&item.current_content);
        item.var_dump_count += vd_count;
        item.current_content = after_dump;
    }

    // Phase 5: Stage 3 - Typecasting Pattern & Syntax Transformations across ALL files
    for item in &mut items {
        // Strict equality (=== / !== -> == / !=)
        let after_eq = super::replace_strict_equality_operators(&item.current_content);
        item.strict_eq_count += item.current_content.len() - after_eq.len();
        item.current_content = after_eq;

        // Strip redundant declares
        let (after_dec, d_count) = strip_declare_statements(&item.current_content);
        item.declare_count += d_count;
        item.current_content = after_dec;

        // Type casts ((int)$x -> int($x))
        let (after_casts, cast_c) = replace_type_casts(&item.current_content);
        item.cast_count += cast_c;
        item.current_content = after_casts;

        // List destructuring
        let (after_list, l_count) = replace_list_destructuring(&item.current_content);
        item.list_destructure_count += l_count;
        item.current_content = after_list;

        // Foreach to for-in
        let (after_fe, fe_count) = replace_foreach_with_for_in(&item.current_content);
        item.foreach_count += fe_count;
        item.current_content = after_fe;

        // Remove error suppression @
        let (after_supp, s_count) = remove_error_suppression(&item.current_content);
        item.error_suppress_count += s_count;
        item.current_content = after_supp;

        // Superglobals access
        let (after_get, g_count) = replace_get_array_access(&item.current_content);
        item.get_replace_count += g_count;
        item.current_content = after_get;

        let (after_post, p_count) = replace_post_array_access(&item.current_content);
        item.post_replace_count += p_count;
        item.current_content = after_post;

        // Globals replacement
        let (after_glob, glob_c) = replace_globals(&item.current_content);
        item.global_replace_count += glob_c;
        item.current_content = after_glob;

        // Cookie sets and session sets
        let (after_cook, cook_c) = upgrade_cookie_sets(&item.current_content);
        item.cookie_set_count += cook_c;
        item.current_content = after_cook;

        let (after_sess, sess_c) = upgrade_session_sets(&item.current_content);
        item.cookie_set_count += sess_c;
        item.current_content = after_sess;

        // Dot concatenation (`.` / `.=`) is handled by one-time `rhp migrate --syntax-change`.
        // In idempotent `rhp migrate` mode, `.` is preserved as the member-access operator.

        // Add superglobal declarations
        let (after_lines, added_lines) = add_superglobal_declarations(&item.current_content);
        item.added_lines = added_lines;
        item.current_content = after_lines;

        // Heredocs
        let (after_hd, hd_c) = upgrade_heredoc_blocks(&item.current_content);
        item.heredoc_count += hd_c;
        item.current_content = after_hd;

        // Rune and ctype checks
        item.warnings.extend(check_rune_and_ctype_usage(&item.current_content));

        // Scan for unsupported PHP features (non-blocking)
        item.warnings.extend(scan_for_unsupported_php_features(&item.current_content, &item.file_name));
    }

    // Phase 6: Stage 4 - Commenting error_reporting & ini_set
    for item in &mut items {
        // Comment ini_set calls
        let (after_ini, ini_c) = comment_ini_set_calls(&item.current_content);
        item.ini_set_count += ini_c;
        item.current_content = after_ini;

        // Comment or strip error_reporting calls
        if options.comment_error_reporting {
            let (after_rep, rep_c) = comment_error_reporting_calls(&item.current_content);
            item.error_reporting_count += rep_c;
            item.current_content = after_rep;
        } else {
            let (after_rep, rep_c) = strip_error_reporting(&item.current_content);
            item.error_reporting_count += rep_c;
            item.current_content = after_rep;
        }

        // Re-run void return removal after all syntax migrations so files that
        // failed to parse in Phase 3 (e.g. due to declare/foreach/casts) are cleaned up.
        let (after_void, v_count) = remove_explicit_void_returns(&item.current_content);
        item.void_return_count += v_count;
        item.current_content = after_void;
    }

    // Phase 7: Stage 5 - Resilient Disk Write & Results Aggregation
    for item in &items {
        let is_target_rename = item.target_path.is_some();
        let modified = item.current_content != item.original_content || is_target_rename;
        report.files_scanned += 1;
        if modified {
            report.files_modified += 1;
            if options.fix {
                if let Some(target) = &item.target_path {
                    if let Err(e) = fs::write(target, &item.current_content) {
                        report.warnings.push(format!("[I/O Error] Could not write '{}': {}. Skipping save.", target.display(), e));
                    } else {
                        let _ = fs::remove_file(&item.path);
                    }
                } else if let Err(e) = fs::write(&item.path, &item.current_content) {
                    report.warnings.push(format!("[I/O Error] Could not write '{}': {}. Skipping save.", item.path.display(), e));
                }
            }
            if options.stream {
                let rel_path = format_relative_file_path(&item.path, dir);
                let target_file = item.target_path.as_ref().map(|p| format_relative_file_path(p, dir));
                emit_stream_event(&serde_json::json!({
                    "phase": "project_regex",
                    "event": "file_modified",
                    "file": rel_path,
                    "target_file": target_file,
                    "changes_count": item.changes_count()
                }));
            }
        }
        for w in &item.warnings {
            report.warnings.push(w.clone());
        }

        let file_res = MigrateFileResult {
            file_path: item.file_name.clone(),
            target_file_path: item.target_path.as_ref().map(|p| p.display().to_string()),
            modified,
            added_lines: item.added_lines.clone(),
            cookie_set_count: item.cookie_set_count,
            global_replace_count: item.global_replace_count,
            dot_concat_count: item.dot_concat_count,
            arrow_member_count: item.arrow_member_count,
            php_tag_removed: item.php_tag_removed,
            curl_migrated_count: item.curl_migrated_count,
            curl_multi_count: item.curl_multi_count,
            heredoc_count: item.heredoc_count,
            declare_count: item.declare_count,
            error_reporting_count: item.error_reporting_count,
            ini_set_count: item.ini_set_count,
            cast_count: item.cast_count,
            list_destructure_count: item.list_destructure_count,
            foreach_count: item.foreach_count,
            get_replace_count: item.get_replace_count,
            post_replace_count: item.post_replace_count,
            error_suppress_count: item.error_suppress_count,
            var_dump_count: item.var_dump_count,
            strict_eq_count: item.strict_eq_count,
            byte_param_count: item.byte_param_count,
            param_type_count: item.param_type_count,
            named_arg_count: item.named_arg_count,
            param_order_count: item.param_order_count,
            void_return_count: item.void_return_count,
            legacy_include_count: item.legacy_include_count,
            ob_rewritten_count: item.ob_rewritten_count,
            echo_response_count: item.echo_response_count,
            rade_directive_count: item.rade_directive_count,
            pdo_migrated_count: item.pdo_migrated_count,
            function_keyword_count: item.function_keyword_count,
            warnings: item.warnings.clone(),
            original_content: item.original_content.clone(),
            migrated_content: item.current_content.clone(),
            upgraded_content: item.current_content.clone(),
        };
        report.results.push(file_res);
    }

    if options.stream {
        emit_stream_event(&serde_json::json!({
            "phase": "project_regex",
            "event": "complete",
            "files_modified": report.files_modified,
            "modified_count": report.files_modified
        }));

        // Phase 2: File-by-File Type Resolution & Compiler Verification in Dependency Order
        let order = compute_file_dependency_order(&items, dir);
        let total = items.len();
        let mut migrated_count = 0;
        let mut warning_count = 0;
        let mut total_errors = 0;
        let mut total_warnings = 0;

        for (idx, &item_idx) in order.iter().enumerate() {
            let item = &items[item_idx];
            let index = idx + 1;
            let rel_path = format_relative_file_path(&item.path, dir);

            let is_template = rel_path.ends_with(".rade.rhp")
                || rel_path.ends_with(".blade.php")
                || rel_path.ends_with(".rade")
                || rel_path.ends_with(".phtml")
                || item.target_path.as_ref().map_or(false, |p| {
                    let s = p.to_string_lossy();
                    s.ends_with(".rade.rhp") || s.ends_with(".rade")
                })
                || is_php_view_template(&item.current_content, &rel_path)
                || is_template_source(&item.current_content);

            let (migrated_ok, file_errors, file_warnings) = emit_migrate_file_verify_events(
                &rel_path,
                &item.current_content,
                &item.warnings,
                is_template,
                index,
                total,
            );
            total_errors += file_errors;
            total_warnings += file_warnings;

            if migrated_ok {
                migrated_count += 1;
            } else {
                warning_count += 1;
            }
        }

        report.errors_count = total_errors;

        emit_stream_event(&serde_json::json!({
            "phase": "all_done",
            "event": "complete",
            "files_scanned": report.files_scanned,
            "files_modified": report.files_modified,
            "errors": total_errors,
            "warnings": total_warnings,
            "summary": {
                "migrated": migrated_count,
                "warnings": warning_count,
                "files_scanned": report.files_scanned,
                "files_modified": report.files_modified,
                "errors": total_errors,
                "warnings_count": total_warnings
            }
        }));
    }

    Ok(())
}

/// Emit Phase 2 `file_start`, `diagnostic` (compiler diagnostics and migration warnings),
/// and `file_complete` NDJSON events for one migrated file.
fn emit_migrate_file_verify_events(
    rel_path: &str,
    content: &str,
    migration_warnings: &[String],
    is_template: bool,
    index: usize,
    total: usize,
) -> (bool, usize, usize) {
    emit_stream_event(&serde_json::json!({
        "phase": "file_verify",
        "event": "file_start",
        "file": rel_path,
        "index": index,
        "total": total
    }));

    let diags = if is_template {
        crate::diagnostic::check::check_template_source(content, rel_path, DEFAULT_MAX_ERRORS_PER_FILE)
    } else {
        check_source(content, rel_path, DEFAULT_MAX_ERRORS_PER_FILE)
    };

    let mut errors_count = 0;
    let mut warnings_count = 0;

    for diag in &diags {
        match diag.level {
            crate::diagnostic::DiagnosticLevel::Error
            | crate::diagnostic::DiagnosticLevel::InternalError => errors_count += 1,
            crate::diagnostic::DiagnosticLevel::Warning => warnings_count += 1,
            _ => {}
        }
        emit_stream_event(&serde_json::json!({
            "phase": "file_verify",
            "event": "diagnostic",
            "file": rel_path,
            "level": diag.level.as_str(),
            "code": diag.code,
            "message": diag.message,
            "line": diag.span.start.line,
            "column": diag.span.start.col,
            "col": diag.span.start.col,
            "span": {
                "start": diag.span.start.byte,
                "end": diag.span.end.byte
            },
            "diagnostic": diag
        }));
    }

    for warning in migration_warnings {
        warnings_count += 1;
        emit_stream_event(&serde_json::json!({
            "phase": "file_verify",
            "event": "diagnostic",
            "file": rel_path,
            "level": "warning",
            "code": "migrate-warning",
            "message": warning,
            "line": 1,
            "column": 1,
            "col": 1,
            "span": {
                "start": 0,
                "end": 0
            }
        }));
    }

    let migrated_ok = diags.is_empty() && migration_warnings.is_empty();
    let status = if migrated_ok { "migrated" } else { "warning" };

    emit_stream_event(&serde_json::json!({
        "phase": "file_verify",
        "event": "file_complete",
        "file": rel_path,
        "index": index,
        "total": total,
        "status": status,
        "diagnostics": diags
    }));

    (migrated_ok, errors_count, warnings_count)
}

fn collect_project_files_recursive(
    dir: &Path,
    files: &mut Vec<PathBuf>,
    report: &mut MigrateReport,
) {
    let read_dir = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            report.warnings.push(format!("[I/O Warning] Cannot read directory '{}': {}. Skipping.", dir.display(), e));
            return;
        }
    };

    for entry in read_dir {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                report.warnings.push(format!("[I/O Warning] Failed to inspect entry in '{}': {}. Skipping.", dir.display(), e));
                continue;
            }
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();

        if path.is_dir() {
            if name == "target" || name == ".git" || name == "vendor" || name == "node_modules" {
                continue;
            }
            collect_project_files_recursive(&path, files, report);
        } else if is_php_or_rhp_file(&path) {
            files.push(path);
        }
    }
}

pub fn migrate_directory_recursive(
    dir: &Path,
    options: MigrateOptions,
    _signatures: &HashMap<String, Vec<String>>,
    report: &mut MigrateReport,
) -> io::Result<()> {
    migrate_project_in_stages(dir, options, report)
}

pub fn is_php_or_rhp_file(path: &Path) -> bool {
    let path_str = path.to_string_lossy();
    if path_str.ends_with(".blade.php") || path_str.ends_with(".rade.rhp") {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        matches!(ext, "php" | "rhp" | "phtml" | "blade" | "rade")
    } else {
        false
    }
}

// =========================================================================
// Code Masking: Computes boolean vector indicating if byte is in code
// (outside comments and string literals)
// =========================================================================

fn build_code_mask(source: &str) -> Vec<bool> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut is_code = vec![true; n];
    let mut i = 0;

    while i < n {
        let b = bytes[i];

        // Single-line comment: // or #
        if (b == b'/' && i + 1 < n && bytes[i + 1] == b'/') || b == b'#' {
            while i < n && bytes[i] != b'\n' {
                is_code[i] = false;
                i += 1;
            }
            continue;
        }

        // Multi-line comment: /* ... */
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            is_code[i] = false;
            is_code[i + 1] = false;
            i += 2;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                    is_code[i + 1] = false;
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Single-quoted string: '...'
        if b == b'\'' {
            is_code[i] = false;
            i += 1;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'\\' && i + 1 < n {
                    is_code[i + 1] = false;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Double-quoted string: "..."
        if b == b'"' {
            is_code[i] = false;
            i += 1;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'\\' && i + 1 < n {
                    is_code[i + 1] = false;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Triple-backtick markdown string: ```...```
        if b == b'`' && i + 2 < n && bytes[i + 1] == b'`' && bytes[i + 2] == b'`' {
            is_code[i] = false;
            is_code[i + 1] = false;
            is_code[i + 2] = false;
            i += 3;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'\\' && i + 1 < n {
                    is_code[i + 1] = false;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'`' && i + 2 < n && bytes[i + 1] == b'`' && bytes[i + 2] == b'`' {
                    is_code[i + 1] = false;
                    is_code[i + 2] = false;
                    i += 3;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Backtick string: `...`
        if b == b'`' {
            is_code[i] = false;
            i += 1;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'\\' && i + 1 < n {
                    is_code[i + 1] = false;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'`' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        i += 1;
    }

    is_code
}

/// Mask comments (`//`, `#`, `/*...*/`) and string literals (`'...'`, `"..."`, `` `...` ``, ```` ```...``` ````)
/// as `false` within `[start, end)` of `is_code`.
fn mask_strings_and_comments_in_range(source: &str, start: usize, end: usize, is_code: &mut [bool]) {
    let bytes = source.as_bytes();
    let n = end.min(bytes.len());
    let mut i = start;

    while i < n {
        let b = bytes[i];

        // Single-line comment: // or #
        if (b == b'/' && i + 1 < n && bytes[i + 1] == b'/') || b == b'#' {
            while i < n && bytes[i] != b'\n' {
                is_code[i] = false;
                i += 1;
            }
            continue;
        }

        // Multi-line comment: /* ... */
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            is_code[i] = false;
            is_code[i + 1] = false;
            i += 2;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                    is_code[i + 1] = false;
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Single-quoted string: '...'
        if b == b'\'' {
            is_code[i] = false;
            i += 1;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'\\' && i + 1 < n {
                    is_code[i + 1] = false;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Double-quoted string: "..."
        if b == b'"' {
            is_code[i] = false;
            i += 1;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'\\' && i + 1 < n {
                    is_code[i + 1] = false;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Triple-backtick markdown string: ```...```
        if b == b'`' && i + 2 < n && bytes[i + 1] == b'`' && bytes[i + 2] == b'`' {
            is_code[i] = false;
            is_code[i + 1] = false;
            is_code[i + 2] = false;
            i += 3;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'\\' && i + 1 < n {
                    is_code[i + 1] = false;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'`' && i + 2 < n && bytes[i + 1] == b'`' && bytes[i + 2] == b'`' {
                    is_code[i + 1] = false;
                    is_code[i + 2] = false;
                    i += 3;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Backtick string: `...`
        if b == b'`' {
            is_code[i] = false;
            i += 1;
            while i < n {
                is_code[i] = false;
                if bytes[i] == b'\\' && i + 1 < n {
                    is_code[i + 1] = false;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'`' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        i += 1;
    }
}

fn is_known_rade_directive(name: &str) -> bool {
    matches!(
        name,
        "if" | "elseif"
            | "unless"
            | "isset"
            | "empty"
            | "foreach"
            | "for"
            | "forelse"
            | "while"
            | "switch"
            | "case"
            | "include"
            | "includeIf"
            | "includeWhen"
            | "includeUnless"
            | "includeFirst"
            | "each"
            | "extends"
            | "section"
            | "yield"
            | "push"
            | "prepend"
            | "stack"
            | "component"
            | "slot"
            | "props"
            | "aware"
            | "class"
            | "style"
            | "checked"
            | "selected"
            | "disabled"
            | "readonly"
            | "required"
            | "json"
            | "dd"
            | "dump"
            | "auth"
            | "guest"
            | "env"
            | "production"
            | "error"
            | "method"
            | "can"
            | "cannot"
            | "canany"
            | "vite"
            | "asset"
            | "route"
            | "url"
    )
}

/// Find the closing `@>` for a Rade tag starting after the opening tag, respecting strings/comments.
fn find_rade_close_tag(source: &str, from: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = from;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if (b == b'/' && i + 1 < n && bytes[i + 1] == b'/') || b == b'#' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            i += 2;
            while i < n {
                if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if i + 1 < n && bytes[i] == b'@' && bytes[i + 1] == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Find the closing `?>` for a PHP tag starting after `<?php` or `<?=`, respecting strings/comments.
fn find_php_close_tag(source: &str, from: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = from;
    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if (b == b'/' && i + 1 < n && bytes[i + 1] == b'/') || b == b'#' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            i += 2;
            while i < n {
                if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if i + 1 < n && bytes[i] == b'?' && bytes[i + 1] == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Build a mask where `true` means the byte is inside an RHP statement/expression
/// (i.e. NOT inside a string literal, NOT inside a comment, and NOT inside HTML/template markup).
fn build_code_mask_for_file(source: &str, file_path: &str) -> Vec<bool> {
    if !is_template_file_or_source(source, file_path) {
        return build_code_mask(source);
    }

    let bytes = source.as_bytes();
    let n = bytes.len();
    // Default everything to false (HTML / template text), then enable only code/expression regions
    // with strings and comments masked out.
    let mut is_code = vec![false; n];
    let mut i = 0;

    while i < n {
        // 1. Rade comment `<@-- ... @>`: always non-code
        if bytes[i..].starts_with(b"<@--") {
            if let Some(close) = source[i + 4..].find("@>") {
                i = i + 4 + close + 2;
                continue;
            } else {
                break;
            }
        }

        // 2. Rade blocks: `<@? ... @>`, `<@! ... @>`, `<@ ... @>`
        if bytes[i..].starts_with(b"<@?") {
            let inner_start = i + 3;
            let inner_end = find_rade_close_tag(source, inner_start).unwrap_or(n);
            for b in is_code.iter_mut().take(inner_end).skip(inner_start) {
                *b = true;
            }
            mask_strings_and_comments_in_range(source, inner_start, inner_end, &mut is_code);
            i = if inner_end < n { inner_end + 2 } else { n };
            continue;
        }

        if bytes[i..].starts_with(b"<@!") {
            let inner_start = i + 3;
            let inner_end = find_rade_close_tag(source, inner_start).unwrap_or(n);
            for b in is_code.iter_mut().take(inner_end).skip(inner_start) {
                *b = true;
            }
            mask_strings_and_comments_in_range(source, inner_start, inner_end, &mut is_code);
            i = if inner_end < n { inner_end + 2 } else { n };
            continue;
        }

        if bytes[i..].starts_with(b"<@") {
            let inner_start = i + 2;
            let inner_end = find_rade_close_tag(source, inner_start).unwrap_or(n);
            for b in is_code.iter_mut().take(inner_end).skip(inner_start) {
                *b = true;
            }
            mask_strings_and_comments_in_range(source, inner_start, inner_end, &mut is_code);
            i = if inner_end < n { inner_end + 2 } else { n };
            continue;
        }

        // 3. Remaining PHP tags: `<?= ... ?>` or `<?php ... ?>`
        if bytes[i..].starts_with(b"<?=") {
            let inner_start = i + 3;
            let inner_end = find_php_close_tag(source, inner_start).unwrap_or(n);
            for b in is_code.iter_mut().take(inner_end).skip(inner_start) {
                *b = true;
            }
            mask_strings_and_comments_in_range(source, inner_start, inner_end, &mut is_code);
            i = if inner_end < n { inner_end + 2 } else { n };
            continue;
        }

        if bytes[i..].starts_with(b"<?php") {
            let inner_start = i + 5;
            let inner_end = find_php_close_tag(source, inner_start).unwrap_or(n);
            for b in is_code.iter_mut().take(inner_end).skip(inner_start) {
                *b = true;
            }
            mask_strings_and_comments_in_range(source, inner_start, inner_end, &mut is_code);
            i = if inner_end < n { inner_end + 2 } else { n };
            continue;
        }

        // 4. Rade directives with parenthesized expressions: `@if(...)`, `@foreach(...)`, etc.
        if bytes[i] == b'@' {
            let preceded_by_word = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !preceded_by_word && i + 1 < n && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_') {
                let name_start = i + 1;
                let mut name_end = name_start;
                while name_end < n && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'_') {
                    name_end += 1;
                }
                let dir_name = &source[name_start..name_end];
                if is_known_rade_directive(dir_name) {
                    let mut p = name_end;
                    while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
                        p += 1;
                    }
                    if p < n && bytes[p] == b'(' {
                        let arg_start = p + 1;
                        let mut j = arg_start;
                        let mut depth = 1usize;
                        while j < n && depth > 0 {
                            let b = bytes[j];
                            if b == b'\'' || b == b'"' || b == b'`' {
                                let quote = b;
                                j += 1;
                                while j < n {
                                    if bytes[j] == b'\\' && j + 1 < n {
                                        j += 2;
                                        continue;
                                    }
                                    if bytes[j] == quote {
                                        j += 1;
                                        break;
                                    }
                                    j += 1;
                                }
                                continue;
                            }
                            if b == b'(' {
                                depth += 1;
                            } else if b == b')' {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            j += 1;
                        }
                        if depth == 0 {
                            for b in is_code.iter_mut().take(j).skip(arg_start) {
                                *b = true;
                            }
                            mask_strings_and_comments_in_range(source, arg_start, j, &mut is_code);
                            i = j + 1;
                            continue;
                        }
                    }
                }
            }
        }

        i += 1;
    }

    is_code
}

// =========================================================================
// Step 0: Remove <?php from start and ?> from end of PHP files
// =========================================================================

/// Remove `<?php` from the start and `?>` from the end of PHP files.
/// Returns the updated string and whether any tags were removed.
pub fn remove_php_tags(source: &str) -> (String, bool) {
    let mut modified = false;
    let mut s = source.to_string();

    // 1. Remove <?php from start
    let bom_offset = if s.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };

    let without_bom = &s[bom_offset..];
    let trimmed_start = without_bom.trim_start();
    let leading_ws_len = without_bom.len() - trimmed_start.len();

    let is_php_open = if trimmed_start.len() >= 5 {
        trimmed_start[..5].eq_ignore_ascii_case("<?php")
    } else {
        false
    };

    if is_php_open {
        let after_tag = &trimmed_start[5..];
        let valid_tag = after_tag.is_empty()
            || after_tag.starts_with(|c: char| c.is_ascii_whitespace() || c == '?');

        if valid_tag {
            modified = true;
            let mut cut_idx = leading_ws_len + 5;
            let bytes = without_bom.as_bytes();
            let n = bytes.len();

            // Skip spaces/tabs on <?php line
            while cut_idx < n && (bytes[cut_idx] == b' ' || bytes[cut_idx] == b'\t') {
                cut_idx += 1;
            }

            // Skip newline on <?php line if present
            if cut_idx < n && bytes[cut_idx] == b'\r' && cut_idx + 1 < n && bytes[cut_idx + 1] == b'\n' {
                cut_idx += 2;
            } else if cut_idx < n && bytes[cut_idx] == b'\n' {
                cut_idx += 1;
            }

            // Skip any blank lines immediately following <?php line
            loop {
                let mut line_end = cut_idx;
                let mut only_ws = true;
                while line_end < n && bytes[line_end] != b'\n' {
                    if bytes[line_end] != b' ' && bytes[line_end] != b'\t' && bytes[line_end] != b'\r' {
                        only_ws = false;
                        break;
                    }
                    line_end += 1;
                }
                if only_ws && line_end < n && bytes[line_end] == b'\n' {
                    cut_idx = line_end + 1;
                } else {
                    break;
                }
            }

            s = without_bom[cut_idx..].to_string();
        }
    }

    // 2. Remove ?> from end
    if !s.is_empty() {
        let trimmed_end = s.trim_end();
        if trimmed_end.ends_with("?>") {
            let tag_end = trimmed_end.len();
            let tag_start = tag_end - 2;

            let mask = build_code_mask(&s);
            if tag_start < mask.len() && mask[tag_start] {
                modified = true;
                let bytes = s.as_bytes();
                let mut line_start = tag_start;
                while line_start > 0 && (bytes[line_start - 1] == b' ' || bytes[line_start - 1] == b'\t') {
                    line_start -= 1;
                }

                let cut_start = line_start;
                let remaining = s[..cut_start].to_string();

                if !remaining.is_empty() {
                    let had_crlf = s.ends_with("\r\n");
                    let had_trailing_newline = s.ends_with('\n');
                    let trimmed_rem = remaining.trim_end();
                    let mut cleaned = trimmed_rem.to_string();
                    if had_crlf {
                        cleaned.push_str("\r\n");
                    } else if had_trailing_newline || (line_start > 0 && bytes[line_start - 1] == b'\n') {
                        if line_start > 1 && bytes[line_start - 2] == b'\r' {
                            cleaned.push_str("\r\n");
                        } else {
                            cleaned.push('\n');
                        }
                    }
                    s = cleaned;
                } else {
                    s = String::new();
                }
            }
        }
    }

    (s, modified)
}

// =========================================================================
// Step 0.1: Heredoc becomes """, nowdoc becomes raw backticks.
// PHP shell backticks are rewritten to a non-executing string. RHP backticks are raw text.
// =========================================================================

fn escape_migrated_double(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

fn rewrite_php_double_content(content: &str) -> String {
    let bytes = content.as_bytes();
    let mut out = String::with_capacity(content.len());
    let mut i = 0;
    let mut tight_brace = false;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            out.push('\\');
            let ch = content[i + 1..].chars().next().unwrap();
            out.push(ch);
            i += 1 + ch.len_utf8();
            tight_brace = false;
            continue;
        }
        if bytes[i] == b'{' {
            let mut p = i + 1;
            while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }
            if p < bytes.len() && bytes[p] == b'$' && p != i + 1 {
                out.push('{');
                i = p;
                tight_brace = true;
            }
        }
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            let start = i + 2;
            let mut j = start;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'}' && j > start {
                out.push_str("{$");
                out.push_str(&content[start..j]);
                out.push('}');
                i = j + 1;
                continue;
            }
        }
        let prev_is_brace = i > 0 && bytes[i - 1] == b'{';
        if bytes[i] == b'$'
            && !tight_brace
            && !prev_is_brace
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            while j < bytes.len() && bytes[j] == b'-' && j + 1 < bytes.len() && bytes[j + 1] == b'>' {
                let mut k = j + 2;
                if k < bytes.len() && (bytes[k].is_ascii_alphabetic() || bytes[k] == b'_') {
                    k += 1;
                    while k < bytes.len() && (bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_') {
                        k += 1;
                    }
                    j = k;
                } else {
                    break;
                }
            }
            out.push_str("{$");
            out.push_str(&content[i + 1..j]);
            out.push('}');
            i = j;
            tight_brace = false;
            continue;
        }
        tight_brace = false;
        let ch = content[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn rewrite_php_shell_and_quotes(source: &str) -> String {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if bytes[i] == b'#' {
            let start = i;
            i += 1;
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < n {
                i += 2;
            } else {
                i = n;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if bytes[i] == b'\'' {
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    let ch = source[i + 1..].chars().next().unwrap();
                    i += 1 + ch.len_utf8();
                    continue;
                }
                if bytes[i] == b'\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if bytes[i] == b'"' {
            let start = i + 1;
            let mut j = start;
            while j < n {
                if bytes[j] == b'\\' && j + 1 < n {
                    let ch = source[j + 1..].chars().next().unwrap();
                    j += 1 + ch.len_utf8();
                    continue;
                }
                if bytes[j] == b'"' {
                    break;
                }
                j += 1;
            }
            if j < n && bytes[j] == b'"' {
                out.push('"');
                out.push_str(&rewrite_php_double_content(&source[start..j]));
                out.push('"');
                i = j + 1;
                continue;
            }
        }
        if bytes[i] == b'`' {
            let start = i + 1;
            let mut j = start;
            while j < n && bytes[j] != b'`' {
                j += 1;
            }
            if j < n {
                let cmd = &source[start..j];
                out.push_str("/* RHP backticks are raw text, not a shell command */ \"");
                out.push_str(&escape_migrated_double(cmd));
                out.push('"');
                i = j + 1;
                continue;
            }
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn longest_backtick_run(text: &str) -> usize {
    let mut best = 0;
    let mut run = 0;
    for b in text.bytes() {
        if b == b'`' {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

/// Upgrades PHP heredoc (`<<<TAG`) to `"""` and nowdoc (`<<<'TAG'`) to a raw backtick string.
///
/// Heredoc bodies rewrite bare `$var` to `{$var}`. Nowdoc bodies are copied unchanged.
/// A backtick fence longer than any run inside the nowdoc body is chosen.
/// PHP shell backticks are replaced with a comment and a normal string so they are not executed.
pub fn upgrade_heredoc_blocks(source: &str) -> (String, usize) {
    let prepared = rewrite_php_shell_and_quotes(source);
    let source = prepared.as_str();
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    let mut count = 0;

    while i < n {
        // Look for heredoc opening `<<<` in code context
        if mask[i] && bytes[i..].starts_with(b"<<<") {
            let mut p = i + 3;
            // Skip optional horizontal whitespace
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }

            // Extract tag (unquoted, single-quoted nowdoc, or double-quoted heredoc)
            let mut tag_str = "";
            let mut nowdoc = false;

            if p < n && (bytes[p] == b'\'' || bytes[p] == b'"') {
                let quote = bytes[p];
                nowdoc = quote == b'\'';
                p += 1;
                let start = p;
                while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                    p += 1;
                }
                let t = &source[start..p];
                if p < n && bytes[p] == quote && !t.is_empty() {
                    p += 1; // consume closing quote
                    tag_str = t;
                }
            } else if p < n && (bytes[p].is_ascii_alphabetic() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                let start = p;
                p += 1;
                while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                    p += 1;
                }
                tag_str = &source[start..p];
            }

            // Check if followed by spaces and newline
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }

            let is_valid_opening = !tag_str.is_empty() && (
                (p < n && (bytes[p] == b'\n' || bytes[p] == b'\r')) || p == n
            );

            if is_valid_opening {
                // Determine markdown language tag
                let tag_lower = tag_str.to_ascii_lowercase();
                let lang = match tag_lower.as_str() {
                    "eof" | "eod" | "eot" | "end" | "str" | "text" | "string" | "txt" | "data" | "doc" | "heredoc" | "nowdoc" => "",
                    _ => &tag_lower,
                };

                // Advance p to start of body (skipping \r?\n)
                let mut body_p = p;
                if body_p < n && bytes[body_p] == b'\r' && body_p + 1 < n && bytes[body_p + 1] == b'\n' {
                    body_p += 2;
                } else if body_p < n && bytes[body_p] == b'\n' {
                    body_p += 1;
                }

                let mut cur = body_p;
                let mut found_closing = None;

                while cur <= n {
                    let line_start = cur;
                    let mut s = line_start;
                    while s < n && (bytes[s] == b' ' || bytes[s] == b'\t') {
                        s += 1;
                    }

                    if cur < n && source[s..].starts_with(tag_str) {
                        let after_tag = s + tag_str.len();
                        let mut rest = after_tag;
                        while rest < n && (bytes[rest] == b' ' || bytes[rest] == b'\t') {
                            rest += 1;
                        }

                        let is_valid_closing = if rest >= n {
                            true
                        } else {
                            let b = bytes[rest];
                            match b {
                                b'\r' | b'\n' | b';' | b',' | b')' | b']' | b'}' | b'.' | b'+' | b'-' | b'*' | b'/' | b'?' | b':' => true,
                                _ => false,
                            }
                        };

                        if is_valid_closing {
                            found_closing = Some((line_start, s, after_tag));
                            break;
                        }
                    }

                    // Advance to next line
                    while cur < n && bytes[cur] != b'\n' {
                        cur += 1;
                    }
                    if cur < n && bytes[cur] == b'\n' {
                        cur += 1;
                    } else {
                        break;
                    }
                }

                if let Some((_line_start, s, after_tag)) = found_closing {
                    let body = &source[body_p..s];
                    if nowdoc {
                        let fence = "`".repeat(longest_backtick_run(body) + 1);
                        out.push_str(&fence);
                        out.push_str(&source[p..body_p]);
                        out.push_str(body);
                        out.push_str(&fence);
                    } else {
                        let _ = lang;
                        out.push_str("\"\"\"");
                        out.push_str(&source[p..body_p]);
                        out.push_str(&rewrite_php_double_content(body));
                        out.push_str("\"\"\"");
                    }
                    // Advance outer loop index to after_tag
                    i = after_tag;
                    count += 1;
                    continue;
                }
            }
        }

        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, count)
}

// =========================================================================
// Step 1: Replace $_GLOBAL and $GLOBALS with original global values
// =========================================================================

struct TextEdit {
    start: usize,
    end: usize,
    replacement: String,
}

// =========================================================================
// Step 0.5: Replace cURL functions with Http facade and flag curl_multi_*
// =========================================================================

fn get_line_start(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    let mut p = pos.min(bytes.len());
    while p > 0 && bytes[p - 1] != b'\n' {
        p -= 1;
    }
    p
}

fn get_line_end(source: &str, pos: usize) -> usize {
    let bytes = source.as_bytes();
    let mut p = pos.min(bytes.len());
    while p < bytes.len() && bytes[p] != b'\n' {
        p += 1;
    }
    if p < bytes.len() && bytes[p] == b'\n' {
        p += 1;
    }
    p
}

fn split_array_items(s: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in s.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            current.push(ch);
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            current.push(ch);
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            current.push(ch);
            continue;
        }
        if ch == ',' && !in_single && !in_double {
            let trimmed = current.trim().to_string();
            if !trimmed.is_empty() {
                items.push(trimmed);
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    let trimmed = current.trim().to_string();
    if !trimmed.is_empty() {
        items.push(trimmed);
    }
    items
}

fn extract_bearer_token(item: &str) -> Option<String> {
    let trimmed = item.trim();
    // Pattern 1: "Authorization: Bearer " . $token or "Authorization: Bearer " + $token
    let re_concat = Regex::new(
        r#"^['"]Authorization:\s*Bearer\s*['"]\s*(?:\.|\+)\s*(.+)$"#,
    ).ok()?;
    if let Some(caps) = re_concat.captures(trimmed) {
        return Some(caps.get(1).unwrap().as_str().trim().to_string());
    }
    // Pattern 2: "Authorization: Bearer xyz"
    let re_literal = Regex::new(
        r#"^['"]Authorization:\s*Bearer\s+([^'"]+)['"]$"#,
    ).ok()?;
    if let Some(caps) = re_literal.captures(trimmed) {
        return Some(format!("\"{}\"", caps.get(1).unwrap().as_str().trim()));
    }
    None
}

#[derive(Default, Debug)]
struct ParsedCurlSession {
    url: Option<String>,
    method: String,
    body: Option<String>,
    headers: Vec<String>,
    bearer_token: Option<String>,
    basic_auth: Option<String>,
    timeout: Option<String>,
    connect_timeout: Option<String>,
    without_verifying: bool,
    res_var: Option<String>,
    status_var: Option<String>,
}

fn extract_first_call_arg(s: &str) -> &str {
    let mut depth_paren = 0;
    let mut depth_bracket = 0;
    let mut depth_brace = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if in_single || in_double {
            continue;
        }
        match ch {
            '(' => depth_paren += 1,
            ')' => depth_paren -= 1,
            '[' => depth_bracket += 1,
            ']' => depth_bracket -= 1,
            '{' => depth_brace += 1,
            '}' => depth_brace -= 1,
            ',' if depth_paren == 0 && depth_bracket == 0 && depth_brace == 0 => {
                return s[..idx].trim();
            }
            _ => {}
        }
    }
    s.trim()
}

fn parse_curl_block_options(block_text: &str, init_url: &str) -> ParsedCurlSession {
    let mut opts = ParsedCurlSession::default();
    opts.method = "get".to_string();

    if !init_url.trim().is_empty() {
        opts.url = Some(init_url.trim().to_string());
    }

    let mut apply_opt = |opt_name: &str, opt_val: &str| {
        let trimmed_val = opt_val.trim();
        match opt_name {
            "CURLOPT_URL" => {
                opts.url = Some(trimmed_val.to_string());
            }
            "CURLOPT_POST" => {
                if trimmed_val == "1" || trimmed_val.eq_ignore_ascii_case("true") {
                    opts.method = "post".to_string();
                }
            }
            "CURLOPT_CUSTOMREQUEST" => {
                let clean_m = trimmed_val.trim_matches('"').trim_matches('\'').to_lowercase();
                if !clean_m.is_empty() {
                    opts.method = clean_m;
                }
            }
            "CURLOPT_HTTPGET" => {
                if trimmed_val == "1" || trimmed_val.eq_ignore_ascii_case("true") {
                    opts.method = "get".to_string();
                }
            }
            "CURLOPT_POSTFIELDS" => {
                let encoded_inner = if trimmed_val.starts_with("json_encode(") && trimmed_val.ends_with(')') {
                    Some(&trimmed_val["json_encode(".len()..trimmed_val.len() - 1])
                } else if trimmed_val.starts_with("Json::encode(") && trimmed_val.ends_with(')') {
                    Some(&trimmed_val["Json::encode(".len()..trimmed_val.len() - 1])
                } else {
                    None
                };
                if let Some(inner) = encoded_inner {
                    let data_arg = extract_first_call_arg(inner.trim());
                    opts.body = Some(data_arg.to_string());
                } else {
                    opts.body = Some(trimmed_val.to_string());
                }
            }
            "CURLOPT_HTTPHEADER" => {
                if let Some(open_b) = trimmed_val.find('[') {
                    if let Some(close_b) = trimmed_val.rfind(']') {
                        let inner = &trimmed_val[open_b + 1..close_b];
                        for item in split_array_items(inner) {
                            if let Some(tok) = extract_bearer_token(&item) {
                                opts.bearer_token = Some(tok);
                            } else if item.to_lowercase().contains("content-type: application/json") {
                                // Content-type json handled natively
                            } else if !item.is_empty() {
                                opts.headers.push(item);
                            }
                        }
                    }
                }
            }
            "CURLOPT_USERPWD" => {
                opts.basic_auth = Some(trimmed_val.to_string());
            }
            "CURLOPT_TIMEOUT" => {
                opts.timeout = Some(trimmed_val.to_string());
            }
            "CURLOPT_CONNECTTIMEOUT" => {
                opts.connect_timeout = Some(trimmed_val.to_string());
            }
            "CURLOPT_SSL_VERIFYPEER" => {
                if trimmed_val == "0" || trimmed_val.eq_ignore_ascii_case("false") {
                    opts.without_verifying = true;
                }
            }
            _ => {}
        }
    };

    // 1. Parse individual curl_setopt($ch, CONST, VALUE)
    let re_setopt = Regex::new(
        r#"(?:\\)?curl_setopt\s*\(\s*\$[a-zA-Z_][a-zA-Z0-9_]*\s*,\s*([A-Za-z0-9_]+)\s*,\s*([^;]+)\)\s*;"#,
    ).unwrap();
    for caps in re_setopt.captures_iter(block_text) {
        apply_opt(&caps[1], &caps[2]);
    }

    // 2. Parse batch curl_setopt_array($ch, [...])
    let re_setopt_array = Regex::new(
        r#"(?:\\)?curl_setopt_array\s*\(\s*\$[a-zA-Z_][a-zA-Z0-9_]*\s*,\s*\[([^;]*)\]\s*\)\s*;"#,
    ).unwrap();
    let re_array_entry = Regex::new(
        r#"(CURLOPT_[A-Z0-9_]+)\s*=>\s*([^,\r\n]+)"#,
    ).unwrap();

    for caps in re_setopt_array.captures_iter(block_text) {
        let inner = &caps[1];
        for entry in re_array_entry.captures_iter(inner) {
            apply_opt(&entry[1], &entry[2]);
        }
    }

    // 3. Execution variable
    let re_exec_assign = Regex::new(
        r#"\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*(?:\\)?curl_exec\s*\("#,
    ).unwrap();
    if let Some(caps) = re_exec_assign.captures(block_text) {
        opts.res_var = Some(caps[1].to_string());
    } else if block_text.contains("curl_exec(") {
        opts.res_var = None;
    }

    // 4. Status code variable
    let re_getinfo = Regex::new(
        r#"\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*(?:\\)?curl_getinfo\s*\([^,;)]*,\s*CURLINFO_(?:HTTP|RESPONSE)_CODE\s*\)\s*;"#,
    ).unwrap();
    if let Some(caps) = re_getinfo.captures(block_text) {
        opts.status_var = Some(caps[1].to_string());
    }

    opts
}

fn build_http_chain(opts: &ParsedCurlSession) -> String {
    let mut chain = String::from("Http::");

    if let Some(tok) = &opts.bearer_token {
        chain.push_str(&format!("withToken({}).", tok));
    }

    if let Some(auth) = &opts.basic_auth {
        if auth.starts_with('"') && auth.ends_with('"') && auth.contains(':') {
            let inner = &auth[1..auth.len() - 1];
            if let Some((u, p)) = inner.split_once(':') {
                chain.push_str(&format!("withBasicAuth(\"{}\", \"{}\").", u, p));
            } else {
                chain.push_str(&format!("withBasicAuth({}).", auth));
            }
        } else {
            chain.push_str(&format!("withBasicAuth({}).", auth));
        }
    }

    if !opts.headers.is_empty() {
        chain.push_str(&format!("withHeaders([{}]).", opts.headers.join(", ")));
    }

    if let Some(to) = &opts.timeout {
        chain.push_str(&format!("timeout({}).", to));
    }

    if let Some(cto) = &opts.connect_timeout {
        chain.push_str(&format!("connectTimeout({}).", cto));
    }

    if opts.without_verifying {
        chain.push_str("withoutVerifying().");
    }

    let url = opts.url.as_deref().unwrap_or("\"\"");
    let method = if opts.method.is_empty() { "get" } else { &opts.method };

    match method {
        "post" => {
            if let Some(b) = &opts.body {
                chain.push_str(&format!("post({}, {})", url, b));
            } else {
                chain.push_str(&format!("post({})", url));
            }
        }
        "put" => {
            if let Some(b) = &opts.body {
                chain.push_str(&format!("put({}, {})", url, b));
            } else {
                chain.push_str(&format!("put({})", url));
            }
        }
        "patch" => {
            if let Some(b) = &opts.body {
                chain.push_str(&format!("patch({}, {})", url, b));
            } else {
                chain.push_str(&format!("patch({})", url));
            }
        }
        "delete" => {
            if let Some(b) = &opts.body {
                chain.push_str(&format!("delete({}, {})", url, b));
            } else {
                chain.push_str(&format!("delete({})", url));
            }
        }
        _ => {
            chain.push_str(&format!("get({})", url));
        }
    }

    chain
}

/// Upgrades PHP cURL functions to modern RHP `Http` facade.
///
/// Features:
/// - Comments out original cURL code blocks preserving indentation.
/// - Option A: `$response = Http::...; $res = $response->body();`
/// - Option B: If followed by `json_decode`, converts directly to `$data = Http::...->json();`
/// - Unassigned `curl_exec`: automatically wraps in `Future::async(fn() => Http::...);`
/// - Flags `curl_multi_*` loops for manual review with guide link:
///   `https://rhp.dev/docs/reference/unsupported-php#curl-extension`
///   and comments: "You can use Http::pool([...]) / Future::all([...])"
pub fn upgrade_curl_calls(source: &str) -> (String, usize, usize) {
    let mask = build_code_mask(source);
    let mut curl_migrated_count = 0;
    let mut curl_multi_count = 0;

    // Check if any curl_ appears in unmasked code
    let has_curl = {
        let bytes = source.as_bytes();
        let mut found = false;
        let mut idx = 0;
        while idx + 5 <= bytes.len() {
            if mask[idx] && &bytes[idx..idx + 5] == b"curl_" {
                found = true;
                break;
            }
            idx += 1;
        }
        found
    };

    if !has_curl {
        return (source.to_string(), 0, 0);
    }

    let mut current = source.to_string();

    // ---------------------------------------------------------------------
    // Pass 1: Flag and comment out curl_multi_* loops/calls
    // ---------------------------------------------------------------------
    let re_multi_line = Regex::new(r#"(?m)^([ \t]*).*?\bcurl_multi_[a-zA-Z0-9_]+\b.*$"#).unwrap();
    let re_multi_do_loop = Regex::new(
        r#"(?s)do\s*\{[^{}]*curl_multi_[^{}]*\}\s*while\s*\([^;]*\);"#,
    ).unwrap();

    let mut multi_spans: Vec<(usize, usize)> = Vec::new();

    for m in re_multi_do_loop.find_iter(&current) {
        let mask_cur = build_code_mask(&current);
        if mask_cur[m.start()] {
            let s = get_line_start(&current, m.start());
            let e = get_line_end(&current, m.end());
            multi_spans.push((s, e));
        }
    }

    for m in re_multi_line.find_iter(&current) {
        let mask_cur = build_code_mask(&current);
        if mask_cur[m.start()] {
            let s = get_line_start(&current, m.start());
            let e = get_line_end(&current, m.end());
            let already_covered = multi_spans.iter().any(|(ms, me)| s >= *ms && e <= *me);
            if !already_covered {
                multi_spans.push((s, e));
            }
        }
    }

    multi_spans.sort_by_key(|s| s.0);
    let mut merged_multi_spans: Vec<(usize, usize)> = Vec::new();
    for span in multi_spans {
        if let Some(last) = merged_multi_spans.last_mut() {
            if span.0 <= last.1 + 100 && current[last.1..span.0].trim().is_empty() {
                last.1 = last.1.max(span.1);
                continue;
            }
        }
        merged_multi_spans.push(span);
    }

    if !merged_multi_spans.is_empty() {
        let mut edits: Vec<TextEdit> = Vec::new();
        for (start, end) in merged_multi_spans {
            let chunk = &current[start..end];
            let first_line = chunk.lines().next().unwrap_or("");
            let indent_len = first_line.len() - first_line.trim_start().len();
            let indent = &first_line[..indent_len];

            let mut replacement = String::new();
            replacement.push_str(&format!(
                "{}// NOTICE: curl_multi_* requires manual review. See https://rhp.dev/docs/reference/unsupported-php#curl-extension\n",
                indent
            ));
            replacement.push_str(&format!(
                "{}// You can use Http::pool([...]) / Future::all([...])\n",
                indent
            ));

            for line in chunk.lines() {
                if line.trim().is_empty() {
                    replacement.push('\n');
                } else {
                    let l_ind_len = line.len() - line.trim_start().len();
                    let l_ind = &line[..l_ind_len];
                    let l_content = &line[l_ind_len..];
                    replacement.push_str(l_ind);
                    replacement.push_str("// ");
                    replacement.push_str(l_content);
                    replacement.push('\n');
                }
            }

            edits.push(TextEdit {
                start,
                end,
                replacement,
            });
            curl_multi_count += 1;
        }

        edits.sort_by(|a, b| b.start.cmp(&a.start));
        for edit in edits {
            current.replace_range(edit.start..edit.end, &edit.replacement);
        }
    }

    // ---------------------------------------------------------------------
    // Pass 2: Upgrade standard curl_* handle blocks to Http facade
    // ---------------------------------------------------------------------
    let re_init = Regex::new(
        r#"(?m)^([ \t]*)(?:\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*)?(?:\\)?curl_init\s*\(([^)]*)\)\s*;"#,
    ).unwrap();

    let mut session_edits: Vec<TextEdit> = Vec::new();
    let mask_pass2 = build_code_mask(&current);

    for caps in re_init.captures_iter(&current) {
        let mat = caps.get(0).unwrap();
        if !mask_pass2[mat.start()] {
            continue;
        }

        let base_indent = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let handle_var = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let init_url = caps.get(3).map(|m| m.as_str()).unwrap_or("");

        let block_start = get_line_start(&current, mat.start());

        let search_start = mat.end();
        let rem = &current[search_start..];

        let mut session_end_offset = None;

        if !handle_var.is_empty() {
            let re_close = Regex::new(&format!(
                r#"(?:\\)?curl_close\s*\(\s*\${}\s*\)\s*;"#,
                regex::escape(handle_var)
            )).unwrap();
            if let Some(m_close) = re_close.find(rem) {
                session_end_offset = Some(search_start + m_close.end());
            }
        }

        if session_end_offset.is_none() {
            let pattern_exec = if !handle_var.is_empty() {
                format!(r#"(?:\\)?curl_exec\s*\(\s*\${}\s*\)\s*;"#, regex::escape(handle_var))
            } else {
                r#"(?:\\)?curl_exec\s*\([^)]*\)\s*;"#.to_string()
            };
            if let Ok(re_exec) = Regex::new(&pattern_exec) {
                if let Some(m_exec) = re_exec.find(rem) {
                    session_end_offset = Some(search_start + m_exec.end());
                }
            }
        }

        let session_end = match session_end_offset {
            Some(end) => end,
            None => continue,
        };

        let intermediate_text = &current[block_start..session_end];
        let opts = parse_curl_block_options(intermediate_text, init_url);

        let mut json_decode_var: Option<String> = None;
        let mut final_block_end = session_end;

        if let Some(ref rv) = opts.res_var {
            let after_session = &current[session_end..];
            let trimmed_after = after_session.trim_start();
            let whitespace_len = after_session.len() - trimmed_after.len();

            let re_json_decode = Regex::new(&format!(
                r#"^\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*(?:\\)?(?:json_decode|Json::decode)\s*\(\s*\${}\s*(?:,\s*(?:true|false|1|0))?\s*\)\s*;"#,
                regex::escape(rv)
            )).unwrap();

            if let Some(dec_caps) = re_json_decode.captures(trimmed_after) {
                let dec_match = dec_caps.get(0).unwrap();
                json_decode_var = Some(dec_caps[1].to_string());
                final_block_end = session_end + whitespace_len + dec_match.end();
            }
        }

        let block_end = get_line_end(&current, final_block_end);
        let block_text = &current[block_start..block_end];

        let chain = build_http_chain(&opts);

        let mut synthesized = String::new();
        if opts.res_var.is_none() {
            synthesized.push_str(&format!("{}Future::async(fn() => {});\n", base_indent, chain));
        } else if let Some(ref data_var) = json_decode_var {
            if let Some(ref sv) = opts.status_var {
                synthesized.push_str(&format!("{}$response = {};\n", base_indent, chain));
                synthesized.push_str(&format!("{}${} = $response.status();\n", base_indent, sv));
                synthesized.push_str(&format!("{}${} = $response.json();\n", base_indent, data_var));
            } else {
                synthesized.push_str(&format!("{}${} = {}.json();\n", base_indent, data_var, chain));
            }
        } else {
            let rv = opts.res_var.as_ref().unwrap();
            if let Some(ref sv) = opts.status_var {
                synthesized.push_str(&format!("{}$response = {};\n", base_indent, chain));
                synthesized.push_str(&format!("{}${} = $response.body();\n", base_indent, rv));
                synthesized.push_str(&format!("{}${} = $response.status();\n", base_indent, sv));
            } else {
                synthesized.push_str(&format!("{}$response = {};\n", base_indent, chain));
                synthesized.push_str(&format!("{}${} = $response.body();\n", base_indent, rv));
            }
        }

        let mut commented = String::new();
        for line in block_text.lines() {
            if line.trim().is_empty() {
                commented.push('\n');
            } else {
                let l_ind_len = line.len() - line.trim_start().len();
                let l_ind = &line[..l_ind_len];
                let l_content = &line[l_ind_len..];
                commented.push_str(l_ind);
                commented.push_str("// ");
                commented.push_str(l_content);
                commented.push('\n');
            }
        }

        let replacement = format!("{}{}", commented, synthesized);

        session_edits.push(TextEdit {
            start: block_start,
            end: block_end,
            replacement,
        });
        curl_migrated_count += 1;
    }

    session_edits.sort_by(|a, b| b.start.cmp(&a.start));
    for edit in session_edits {
        current.replace_range(edit.start..edit.end, &edit.replacement);
    }

    // ---------------------------------------------------------------------
    // Pass 3: Clean up remaining standalone curl_errno / curl_error
    // ---------------------------------------------------------------------
    let mask_pass3 = build_code_mask(&current);
    let mut cleanup_edits: Vec<TextEdit> = Vec::new();

    let re_errno = Regex::new(r#"(?:\\)?curl_errno\s*\(\s*\$[a-zA-Z_][a-zA-Z0-9_]*\s*\)"#).unwrap();
    for mat in re_errno.find_iter(&current) {
        if mask_pass3[mat.start()] {
            cleanup_edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement: "$response.failed()".to_string(),
            });
        }
    }

    let re_error = Regex::new(r#"(?:\\)?curl_error\s*\(\s*\$[a-zA-Z_][a-zA-Z0-9_]*\s*\)"#).unwrap();
    for mat in re_error.find_iter(&current) {
        if mask_pass3[mat.start()] {
            cleanup_edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement: "\"HTTP error: \" + string($response.status())".to_string(),
            });
        }
    }

    let re_standalone_close = Regex::new(r#"(?m)^([ \t]*)(?:\\)?curl_close\s*\(\s*\$[a-zA-Z_][a-zA-Z0-9_]*\s*\)\s*;"#).unwrap();
    for caps in re_standalone_close.captures_iter(&current) {
        let mat = caps.get(0).unwrap();
        if mask_pass3[mat.start()] {
            let ind = &caps[1];
            cleanup_edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement: format!("{}// curl_close(...);", ind),
            });
        }
    }

    cleanup_edits.sort_by(|a, b| b.start.cmp(&a.start));
    for edit in cleanup_edits {
        current.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (current, curl_migrated_count, curl_multi_count)
}

// =========================================================================
// Step 1: Replace $_GLOBAL and $GLOBALS with original global values
// =========================================================================

/// Replace `$_GLOBAL['var']`, `$_GLOBALS['var']`, and `$GLOBALS['var']` with `$var`.
/// Dynamic variable access `$GLOBALS[$k]` becomes `$$k`.
/// Standalone `$_GLOBAL` becomes `$GLOBALS`.
fn replace_globals(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let mut edits: Vec<TextEdit> = Vec::new();

    let re_literal = Regex::new(
        r#"(?:\$_GLOBAL|\$_GLOBALS|\$GLOBALS)\s*\[\s*['"]([a-zA-Z_][a-zA-Z0-9_]*)['"]\s*\]"#,
    ).unwrap();

    let re_dynamic = Regex::new(
        r#"(?:\$_GLOBAL|\$_GLOBALS|\$GLOBALS)\s*\[\s*\$([a-zA-Z_][a-zA-Z0-9_]*)\s*\]"#,
    ).unwrap();

    let re_standalone = Regex::new(r"\$_GLOBAL\b").unwrap();

    // 1. Literal subscript replacements: $_GLOBAL['foo'] -> $foo
    for caps in re_literal.captures_iter(source) {
        let mat = caps.get(0).unwrap();
        if mask[mat.start()] {
            let var_name = caps.get(1).unwrap().as_str();
            edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement: format!("${}", var_name),
            });
        }
    }

    // 2. Dynamic subscript replacements: $_GLOBAL[$foo] -> $$foo
    for caps in re_dynamic.captures_iter(source) {
        let mat = caps.get(0).unwrap();
        if mask[mat.start()] {
            let var_name = caps.get(1).unwrap().as_str();
            edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement: format!("$${}", var_name),
            });
        }
    }

    // Sort edits descending by start offset
    edits.sort_by(|a, b| b.start.cmp(&a.start));

    let mut result = source.to_string();
    let count = edits.len();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    // 3. Standalone $_GLOBAL -> $GLOBALS on any remaining instances
    let mask_after = build_code_mask(&result);
    let mut standalone_edits: Vec<TextEdit> = Vec::new();
    for mat in re_standalone.find_iter(&result) {
        if mask_after[mat.start()] {
            standalone_edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement: "$GLOBALS".to_string(),
            });
        }
    }
    standalone_edits.sort_by(|a, b| b.start.cmp(&a.start));
    let standalone_count = standalone_edits.len();
    for edit in standalone_edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count + standalone_count)
}

// =========================================================================
// Step 2: Upgrade cookie sets to Cookie::set(...)
// =========================================================================

/// Upgrades:
/// - `$_COOKIE['key'] = $val;` -> `Cookie::set('key', $val);`
/// - `setcookie(...)` -> `Cookie::set(...)`
/// - `setrawcookie(...)` -> `Cookie::set(...)`
fn upgrade_cookie_sets(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let mut edits: Vec<TextEdit> = Vec::new();

    let re_cookie_assign = Regex::new(
        r#"\$_COOKIE\s*\[\s*(['"][^'"]+['"]|\$[a-zA-Z_][a-zA-Z0-9_]*)\s*\]\s*=\s*([^;]+);"#
    ).unwrap();

    let re_setcookie = Regex::new(r"(?:\b|\\)(setcookie|setrawcookie)\s*\(").unwrap();

    // 1. $_COOKIE[...] = ...; -> Cookie::set(...);
    for caps in re_cookie_assign.captures_iter(source) {
        let mat = caps.get(0).unwrap();
        if mask[mat.start()] {
            let key = caps.get(1).unwrap().as_str();
            let val = caps.get(2).unwrap().as_str().trim();
            edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement: format!("Cookie::set({}, {});", key, val),
            });
        }
    }

    // 2. setcookie(...) -> Cookie::set(...), setrawcookie(...) -> Response::rawCookie(...)
    for caps in re_setcookie.captures_iter(source) {
        let mat = caps.get(0).unwrap();
        let fn_name = caps.get(1).unwrap().as_str();
        if mask[mat.start()] {
            let replacement = if fn_name.eq_ignore_ascii_case("setrawcookie") {
                "Response::rawCookie(".to_string()
            } else {
                "Cookie::set(".to_string()
            };
            edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement,
            });
        }
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start));
    let count = edits.len();

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

/// Upgrades:
/// - `$_SESSION['key'] = $val;` -> `Session::set('key', $val);`
fn upgrade_session_sets(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let mut edits: Vec<TextEdit> = Vec::new();

    let re_session_assign = Regex::new(
        r#"\$_SESSION\s*\[\s*(['"][^'"]+['"]|\$[a-zA-Z_][a-zA-Z0-9_]*)\s*\]\s*=\s*([^;]+);"#
    ).unwrap();

    for caps in re_session_assign.captures_iter(source) {
        let mat = caps.get(0).unwrap();
        if mask[mat.start()] {
            let key = caps.get(1).unwrap().as_str();
            let val = caps.get(2).unwrap().as_str().trim();
            edits.push(TextEdit {
                start: mat.start(),
                end: mat.end(),
                replacement: format!("Session::set({}, {});", key, val),
            });
        }
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start));
    let count = edits.len();

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

// =========================================================================
// Step 2.9: Convert string concatenation chains to template string interpolation:
// E.g. `"hello " . $x . " how are you"` -> `` `hello {$x} how are you` ``
// and `'.$x`, `".$x`, `` `.$x `` -> `` `...{$x}...` ``
// This reduces dot operators before general dot-to-plus conversion.
// =========================================================================

pub fn interpolate_adjacent_concat_variables(source: &str, _file_path: &str) -> (String, usize) {
    let converted = crate::lint::concat_to_template::convert_concat_to_template_strings(source);
    let count = if converted != source { 1 } else { 0 };
    (converted, count)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxChangeState {
    /// Dot member access (e.g. `$u.name`, `$u?.name`, `$u.{expr}`) is already present.
    AlreadyApplied,
    /// Legacy arrow member access (`->` or `?->`) is still present.
    PendingArrow,
    /// Neither dot member access nor arrow member access was detected.
    Neutral,
}

/// Build a code mask that also unmasks `{$...}` interpolations inside double-quoted /
/// triple-quoted strings and `#[...]` attribute lines.
fn build_code_and_interp_mask(source: &str, file_path: &str) -> Vec<bool> {
    let mut mask = if is_template_file_or_source(source, file_path) {
        build_code_mask_for_file(source, file_path)
    } else {
        build_code_mask(source)
    };
    mask_php_heredocs(source, &mut mask);
    let bytes = source.as_bytes();
    let n = bytes.len();

    // Unmask `#[...]` attributes (which build_code_mask treats as `#` comments)
    let mut i = 0;
    while i + 1 < n {
        if !mask[i] && bytes[i] == b'#' && bytes[i + 1] == b'[' {
            let mut depth = 0usize;
            while i < n {
                mask[i] = true;
                if bytes[i] == b'[' {
                    depth += 1;
                } else if bytes[i] == b']' {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }

    // Unmask tight `{$...}` interpolation expressions inside strings
    i = 0;
    while i + 2 < n {
        if !mask[i] && bytes[i] == b'{' && bytes[i + 1] == b'$' {
            let is_escaped = i > 0 && bytes[i - 1] == b'\\';
            if !is_escaped {
                let mut j = i + 2;
                let mut depth = 1usize;
                let mut in_sq = false;
                let mut in_dq = false;
                while j < n && depth > 0 {
                    if in_sq {
                        if bytes[j] == b'\\' && j + 1 < n {
                            j += 2;
                            continue;
                        }
                        if bytes[j] == b'\'' {
                            in_sq = false;
                        }
                    } else if in_dq {
                        if bytes[j] == b'\\' && j + 1 < n {
                            j += 2;
                            continue;
                        }
                        if bytes[j] == b'"' {
                            in_dq = false;
                        }
                    } else if bytes[j] == b'\'' {
                        in_sq = true;
                    } else if bytes[j] == b'"' {
                        in_dq = true;
                    } else if bytes[j] == b'{' {
                        depth += 1;
                    } else if bytes[j] == b'}' {
                        depth -= 1;
                        if depth == 0 {
                            for k in (i + 1)..j {
                                mask[k] = true;
                            }
                            break;
                        }
                    }
                    j += 1;
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }

    mask_return_type_arrows(source, &mut mask);
    mask
}

/// Return the token indices of the return-type separator (`:` or `->`) in `fun`/`function`/`fn` headers.
fn find_return_type_token_indices(tokens: &[crate::lexer::SpannedToken<'_>]) -> Vec<usize> {
    let n = tokens.len();
    let mut indices = Vec::new();
    let mut i = 0usize;
    while i < n {
        if matches!(tokens[i].token, Token::Fun | Token::Function | Token::Fn) {
            let mut j = i + 1;
            if matches!(tokens[i].token, Token::Fun | Token::Function)
                && j < n
                && matches!(tokens[j].token, Token::Ident(_))
            {
                j += 1;
            }
            if j < n && tokens[j].token == Token::OpenParen {
                let mut depth = 0usize;
                while j < n {
                    if tokens[j].token == Token::OpenParen {
                        depth += 1;
                    } else if tokens[j].token == Token::CloseParen {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    j += 1;
                }
                if j < n && tokens[j].token == Token::Use {
                    j += 1;
                    if j < n && tokens[j].token == Token::OpenParen {
                        let mut udepth = 0usize;
                        while j < n {
                            if tokens[j].token == Token::OpenParen {
                                udepth += 1;
                            } else if tokens[j].token == Token::CloseParen {
                                udepth = udepth.saturating_sub(1);
                                if udepth == 0 {
                                    j += 1;
                                    break;
                                }
                            }
                            j += 1;
                        }
                    }
                }
                if j < n && matches!(tokens[j].token, Token::Arrow | Token::Colon) {
                    indices.push(j);
                }
            }
        }
        i += 1;
    }
    indices
}

/// Mask `->` tokens that appear in `fun` / `function` / `fn` return-type position
/// (after `)` or `use (...)`) so `detect_syntax_change_state` and `replace_arrow_operators`
/// never mistake return-type `->` for legacy member-access `->`.
fn mask_return_type_arrows(source: &str, mask: &mut [bool]) {
    let Ok(tokens) = Lexer::tokenize_with_file_id(source, 0) else {
        return;
    };
    for idx in find_return_type_token_indices(&tokens) {
        if tokens[idx].token == Token::Arrow {
            let span = tokens[idx].span;
            for k in span.start..span.end.min(mask.len()) {
                mask[k] = false;
            }
        }
    }
}

/// Replace `:` with `->` in `fun` / `function` / `fn` return-type position.
/// Idempotent: already-migrated `) -> Type` headers are left untouched.
pub fn migrate_return_type_operator(source: &str) -> (String, usize) {
    let Ok(tokens) = Lexer::tokenize_with_file_id(source, 0) else {
        return (source.to_string(), 0);
    };
    let bytes = source.as_bytes();
    let mut edits: Vec<TextEdit> = Vec::new();

    for idx in find_return_type_token_indices(&tokens) {
        if tokens[idx].token == Token::Colon {
            let colon_span = tokens[idx].span;
            let mut start = colon_span.start;
            while start > 0 && (bytes[start - 1] == b' ' || bytes[start - 1] == b'\t') {
                start -= 1;
            }
            let mut end = colon_span.end;
            while end < bytes.len() && (bytes[end] == b' ' || bytes[end] == b'\t') {
                end += 1;
            }
            edits.push(TextEdit {
                start,
                end,
                replacement: " -> ".to_string(),
            });
        }
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    let count = edits.len();
    edits.sort_by(|a, b| b.start.cmp(&a.start));
    let mut out = source.to_string();
    for edit in edits {
        out.replace_range(edit.start..edit.end, &edit.replacement);
    }
    (out, count)
}

/// Produce a string of the same byte length where masked-out bytes are replaced with spaces
/// (preserving `\n` and `\r`), suitable for regex inspection of code-only regions.
fn masked_code_string(source: &str, mask: &[bool]) -> String {
    let mut out = String::with_capacity(source.len());
    for (idx, ch) in source.char_indices() {
        if mask[idx] || ch == '\n' || ch == '\r' {
            out.push(ch);
        } else {
            for _ in 0..ch.len_utf8() {
                out.push(' ');
            }
        }
    }
    out
}

/// Detect via regexes on masked code whether `--syntax-change` has already been applied.
pub fn detect_syntax_change_state(source: &str, file_path: &str) -> SyntaxChangeState {
    let mask = build_code_and_interp_mask(source, file_path);
    let code_only = masked_code_string(source, &mask);

    let dot_member_re = Regex::new(
        r"(?:(?:\$[a-zA-Z_][a-zA-Z0-9_]*|\)|\]|\b(?:self|static|parent)\b)\s*\.\s*(?:[a-zA-Z_][a-zA-Z0-9_]*|\{)|\?\.[a-zA-Z_{])",
    )
    .unwrap();
    let arrow_re = Regex::new(r"(?:\?->|->)").unwrap();

    if dot_member_re.is_match(&code_only) {
        SyntaxChangeState::AlreadyApplied
    } else if arrow_re.is_match(&code_only) {
        SyntaxChangeState::PendingArrow
    } else {
        SyntaxChangeState::Neutral
    }
}

/// Replace `->` and `?->` member-access operators with `.` and `?.`, including inside `{$...}`
/// string interpolations and Rade template expressions, while preserving multiline indentation.
pub fn replace_arrow_operators(source: &str, file_path: &str) -> (String, usize) {
    let mask = build_code_and_interp_mask(source, file_path);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut count = 0usize;
    let mut i = 0usize;

    while i < n {
        if mask[i] {
            if bytes[i..].starts_with(b"?->") {
                let line_start = out.rfind('\n').map(|idx| idx + 1).unwrap_or(0);
                if out[line_start..].bytes().any(|b| b != b' ' && b != b'\t') {
                    while out.ends_with(' ') || out.ends_with('\t') {
                        out.pop();
                    }
                }
                out.push_str("?.");
                i += 3;
                while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
                count += 1;
                continue;
            }
            if bytes[i..].starts_with(b"->") {
                let line_start = out.rfind('\n').map(|idx| idx + 1).unwrap_or(0);
                if out[line_start..].bytes().any(|b| b != b' ' && b != b'\t') {
                    while out.ends_with(' ') || out.ends_with('\t') {
                        out.pop();
                    }
                }
                out.push('.');
                i += 2;
                while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
                count += 1;
                continue;
            }
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, count)
}

// =========================================================================
// Step 3: Replace dot concatenation (. and .=) with + and +=
// =========================================================================

/// Mask PHP heredoc/nowdoc blocks (`<<<TAG ... TAG`) as non-code so `--syntax-change`
/// does not alter `.` or `->` inside raw heredoc bodies before `upgrade_heredoc_blocks` runs.
fn mask_php_heredocs(source: &str, is_code: &mut [bool]) {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i + 3 < n {
        if is_code[i] && bytes[i] == b'<' && bytes[i + 1] == b'<' && bytes[i + 2] == b'<' {
            let mut p = i + 3;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }
            let quote = if p < n && (bytes[p] == b'\'' || bytes[p] == b'"') {
                let q = bytes[p];
                p += 1;
                Some(q)
            } else {
                None
            };
            let tag_start = p;
            if p < n && (bytes[p].is_ascii_alphabetic() || bytes[p] == b'_') {
                p += 1;
                while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_') {
                    p += 1;
                }
                let tag = &bytes[tag_start..p];
                if let Some(q) = quote {
                    if p < n && bytes[p] == q {
                        p += 1;
                    } else {
                        i += 3;
                        continue;
                    }
                }
                while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
                    p += 1;
                }
                if p < n && (bytes[p] == b'\n' || bytes[p] == b'\r') {
                    for k in i..p {
                        is_code[k] = false;
                    }
                    if bytes[p] == b'\r' && p + 1 < n && bytes[p + 1] == b'\n' {
                        is_code[p] = false;
                        is_code[p + 1] = false;
                        p += 2;
                    } else {
                        is_code[p] = false;
                        p += 1;
                    }
                    while p < n {
                        let line_start = p;
                        while p < n && bytes[p] != b'\n' {
                            is_code[p] = false;
                            p += 1;
                        }
                        if p < n && bytes[p] == b'\n' {
                            is_code[p] = false;
                            p += 1;
                        }
                        let mut ts = line_start;
                        while ts < p && (bytes[ts] == b' ' || bytes[ts] == b'\t') {
                            ts += 1;
                        }
                        if ts + tag.len() <= p && &bytes[ts..ts + tag.len()] == tag {
                            let after = ts + tag.len();
                            if after == p || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_') {
                                break;
                            }
                        }
                    }
                    i = p;
                    continue;
                }
            }
        }
        i += 1;
    }
}

/// Replace PHP dot concatenation (`.` and `.=`) with `+` and `+=`.
/// Ignores occurrences in comments and string literals (via mask).
/// Preserves `...` (ellipsis), `..` (range), and floating point numbers (e.g. `3.14`, `0.5`).
fn replace_dot_operators(source: &str) -> (String, usize) {
    let mut mask = build_code_mask(source);
    mask_php_heredocs(source, &mut mask);
    replace_dot_operators_with_mask(source, &mask)
}

fn replace_dot_operators_with_file(source: &str, file_path: &str) -> (String, usize) {
    let mut mask = build_code_mask_for_file(source, file_path);
    mask_php_heredocs(source, &mut mask);
    replace_dot_operators_with_mask(source, &mask)
}

fn replace_dot_operators_with_mask(source: &str, mask: &[bool]) -> (String, usize) {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();

    let mut i = 0;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        // 1. Check for `...` (ellipsis / splat)
        if bytes[i] == b'.' && i + 2 < n && bytes[i + 1] == b'.' && bytes[i + 2] == b'.' {
            i += 3;
            continue;
        }

        // 2. Check for `..` (range)
        if bytes[i] == b'.' && i + 1 < n && bytes[i + 1] == b'.' {
            i += 2;
            continue;
        }

        // 3. Check for `.=` (dot-assign)
        if bytes[i] == b'.' && i + 1 < n && bytes[i + 1] == b'=' {
            // Ensure not preceded by '.'
            if i > 0 && bytes[i - 1] == b'.' {
                i += 2;
                continue;
            }

            let has_ws_before = i > 0 && bytes[i - 1].is_ascii_whitespace();
            let has_ws_after = i + 2 < n && bytes[i + 2].is_ascii_whitespace();

            let replacement = match (has_ws_before, has_ws_after) {
                (true, true) => "+=".to_string(),
                (false, false) => " += ".to_string(),
                (false, true) => " +=".to_string(),
                (true, false) => "+= ".to_string(),
            };

            edits.push(TextEdit {
                start: i,
                end: i + 2,
                replacement,
            });
            i += 2;
            continue;
        }

        // 4. Check for standalone `.`
        if bytes[i] == b'.' {
            let prev_is_dot = i > 0 && bytes[i - 1] == b'.';
            let next_is_dot = i + 1 < n && bytes[i + 1] == b'.';
            if prev_is_dot || next_is_dot {
                i += 1;
                continue;
            }

            // Check if this dot is part of a floating-point number:
            // a) Digit immediately before AND digit immediately after: e.g. 3.14
            let prev_is_digit = i > 0 && bytes[i - 1].is_ascii_digit();
            let next_is_digit = i + 1 < n && bytes[i + 1].is_ascii_digit();
            if prev_is_digit && next_is_digit {
                i += 1;
                continue;
            }

            // b) Dot immediately followed by a digit (e.g. `.5`):
            if next_is_digit {
                let mut p = i;
                let mut prev_non_ws = None;
                while p > 0 {
                    p -= 1;
                    if !bytes[p].is_ascii_whitespace() {
                        prev_non_ws = Some(bytes[p]);
                        break;
                    }
                }

                let is_float = match prev_non_ws {
                    None => true,
                    Some(b'=' | b'(' | b'[' | b'{' | b',' | b';' | b':' | b'?' | b'!' | b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'&' | b'|' | b'^' | b'~') => true,
                    _ => false,
                };

                if is_float {
                    i += 1;
                    continue;
                }
            }

            // This is a string concatenation operator!
            let has_ws_before = i > 0 && bytes[i - 1].is_ascii_whitespace();
            let has_ws_after = i + 1 < n && bytes[i + 1].is_ascii_whitespace();

            let replacement = match (has_ws_before, has_ws_after) {
                (true, true) => "+".to_string(),
                (false, false) => " + ".to_string(),
                (false, true) => " +".to_string(),
                (true, false) => "+ ".to_string(),
            };

            edits.push(TextEdit {
                start: i,
                end: i + 1,
                replacement,
            });

            i += 1;
            continue;
        }

        i += 1;
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start));
    let count = edits.len();

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

// =========================================================================
// Step 4: Add extra lines if variables are used
// =========================================================================

/// Scan code outside comments/strings and add extra lines for used superglobals.
fn add_superglobal_declarations(source: &str) -> (String, Vec<String>) {
    let mask = build_code_mask(source);

    // Helpers to check if a pattern matches outside comments and strings
    let has_code_match = |re: &Regex| -> bool {
        for mat in re.find_iter(source) {
            if mask[mat.start()] {
                return true;
            }
        }
        false
    };

    // Check if an existing initialization line is present in code
    let re_has_get_init = Regex::new(r"\$_GET\s*=\s*Request::query\s*\(\s*\)\s*;").unwrap();
    let re_has_post_init = Regex::new(r"\$_POST\s*=\s*Request::body\s*\(\s*\)\s*;").unwrap();
    let re_has_server_method_init = Regex::new(r#"\$_SERVER\s*\[\s*['"]REQUEST_METHOD['"]\s*\]\s*=\s*Request::method\s*\(\s*\)\s*;"#).unwrap();
    let re_has_server_ip_init = Regex::new(r#"\$_SERVER\s*\[\s*['"]REMOTE_ADDR['"]\s*\]\s*=\s*Request::ip\s*\(\s*\)\s*;"#).unwrap();
    let re_has_server_host_init = Regex::new(r#"\$_SERVER\s*\[\s*['"]HTTP_HOST['"]\s*\]\s*=\s*Request::host\s*\(\s*\)\s*;"#).unwrap();
    let re_has_files_init = Regex::new(r"\$_FILES\s*=\s*Request::files\s*\(\s*\)\s*;").unwrap();
    let re_has_cookie_init = Regex::new(r"\$_COOKIE\s*=\s*Cookie::get\s*\(\s*\)\s*;").unwrap();
    let re_has_session_init = Regex::new(r"\$_SESSION\s*=\s*(?:Request::session|Session::get|Session::all)\s*\(\s*\)\s*;").unwrap();

    let has_get_init = has_code_match(&re_has_get_init);
    let has_post_init = has_code_match(&re_has_post_init);
    let has_server_method_init = has_code_match(&re_has_server_method_init);
    let has_server_ip_init = has_code_match(&re_has_server_ip_init);
    let has_server_host_init = has_code_match(&re_has_server_host_init);
    let has_files_init = has_code_match(&re_has_files_init);
    let has_cookie_init = has_code_match(&re_has_cookie_init);
    let has_session_init = has_code_match(&re_has_session_init);

    // Check if variables are used outside of the initialization statements themselves
    let is_var_used = |re_var: &Regex, re_init: &Regex| -> bool {
        for mat in re_var.find_iter(source) {
            if mask[mat.start()] {
                // Check if this occurrence is part of an initialization statement
                let is_init_part = re_init.find_iter(source).any(|init_mat| {
                    mat.start() >= init_mat.start() && mat.end() <= init_mat.end()
                });
                if !is_init_part {
                    return true;
                }
            }
        }
        false
    };

    let re_get = Regex::new(r"\$_GET\b").unwrap();
    let re_post = Regex::new(r"\$_POST\b").unwrap();
    let re_server_method = Regex::new(r#"\$_SERVER\s*\[\s*['"]REQUEST_METHOD['"]\s*\]"#).unwrap();
    let re_server_ip = Regex::new(r#"\$_SERVER\s*\[\s*['"]REMOTE_ADDR['"]\s*\]"#).unwrap();
    let re_server_host = Regex::new(r#"\$_SERVER\s*\[\s*['"]HTTP_HOST['"]\s*\]"#).unwrap();
    let re_files = Regex::new(r"\$_FILES\b").unwrap();
    let re_cookie = Regex::new(r"\$_COOKIE\b").unwrap();
    let re_session = Regex::new(r"\$_SESSION\b").unwrap();

    let used_get = is_var_used(&re_get, &re_has_get_init);
    let used_post = is_var_used(&re_post, &re_has_post_init);
    let used_server_method = is_var_used(&re_server_method, &re_has_server_method_init);
    let used_server_ip = is_var_used(&re_server_ip, &re_has_server_ip_init);
    let used_server_host = is_var_used(&re_server_host, &re_has_server_host_init);
    let used_files = is_var_used(&re_files, &re_has_files_init);
    let used_cookie = is_var_used(&re_cookie, &re_has_cookie_init);
    let used_session = is_var_used(&re_session, &re_has_session_init);

    let mut extra_lines = Vec::new();

    if used_get && !has_get_init {
        extra_lines.push("$_GET = Request::query();".to_string());
    }
    if used_post && !has_post_init {
        extra_lines.push("$_POST = Request::body();".to_string());
    }
    if used_server_method && !has_server_method_init {
        extra_lines.push("$_SERVER['REQUEST_METHOD'] = Request::method();".to_string());
    }
    if used_server_ip && !has_server_ip_init {
        extra_lines.push("$_SERVER['REMOTE_ADDR'] = Request::ip();".to_string());
    }
    if used_server_host && !has_server_host_init {
        extra_lines.push("$_SERVER['HTTP_HOST'] = Request::host();".to_string());
    }
    if used_files && !has_files_init {
        extra_lines.push("$_FILES = Request::files();".to_string());
    }
    if used_cookie && !has_cookie_init {
        extra_lines.push("$_COOKIE = Cookie::get();".to_string());
    }
    if used_session && !has_session_init {
        extra_lines.push("$_SESSION = Request::session();".to_string());
    }

    if extra_lines.is_empty() {
        return (source.to_string(), Vec::new());
    }

    let insert_pos = find_insertion_point(source);
    let lines_block = extra_lines.join("\n");

    let mut result = String::with_capacity(source.len() + lines_block.len() + 4);
    result.push_str(&source[..insert_pos]);

    let rest = &source[insert_pos..];
    if rest.starts_with("\r\n") || rest.starts_with('\n') {
        result.push_str(&lines_block);
        result.push('\n');
    } else if insert_pos == source.len() {
        result.push_str(&lines_block);
        result.push('\n');
    } else {
        result.push_str(&lines_block);
        result.push_str("\n\n");
    }
    result.push_str(rest);

    (result, extra_lines)
}

/// Determines the best byte position to insert superglobal initialization lines.
fn find_insertion_point(source: &str) -> usize {
    let trimmed_start = source.trim_start();
    let leading_ws = source.len() - trimmed_start.len();

    if trimmed_start.starts_with("<?php") || trimmed_start.starts_with("<?=") || trimmed_start.starts_with("<?") {
        let tag_len = if trimmed_start.starts_with("<?php") {
            5
        } else if trimmed_start.starts_with("<?=") {
            3
        } else {
            2
        };
        let mut idx = leading_ws + tag_len;

        // Skip remainder of the <?php line
        while idx < source.len() && source.as_bytes()[idx] != b'\n' {
            idx += 1;
        }
        if idx < source.len() && source.as_bytes()[idx] == b'\n' {
            idx += 1;
        }

        // Check if declare(...) follows
        let rem = &source[idx..];
        let trimmed_rem = rem.trim_start();
        if trimmed_rem.starts_with("declare") {
            let offset_to_declare = rem.len() - trimmed_rem.len();
            if let Some(semi_pos) = trimmed_rem.find(';') {
                let mut after_declare = idx + offset_to_declare + semi_pos + 1;
                while after_declare < source.len() && source.as_bytes()[after_declare] != b'\n' {
                    after_declare += 1;
                }
                if after_declare < source.len() && source.as_bytes()[after_declare] == b'\n' {
                    after_declare += 1;
                }
                idx = after_declare;
            }
        }

        // Check if namespace ...; follows
        let rem = &source[idx..];
        let trimmed_rem = rem.trim_start();
        if trimmed_rem.starts_with("namespace ") {
            let offset_to_ns = rem.len() - trimmed_rem.len();
            if let Some(semi_pos) = trimmed_rem.find(';') {
                let mut after_ns = idx + offset_to_ns + semi_pos + 1;
                while after_ns < source.len() && source.as_bytes()[after_ns] != b'\n' {
                    after_ns += 1;
                }
                if after_ns < source.len() && source.as_bytes()[after_ns] == b'\n' {
                    after_ns += 1;
                }
                idx = after_ns;
            }
        }

        idx
    } else {
        // No <?php tag
        let trimmed = source.trim_start();
        let leading_offset = source.len() - trimmed.len();
        let mut idx = leading_offset;

        if trimmed.starts_with("declare") {
            let offset_to_declare = source.len() - trimmed.len();
            if let Some(semi_pos) = trimmed.find(';') {
                let mut after_declare = offset_to_declare + semi_pos + 1;
                while after_declare < source.len() && source.as_bytes()[after_declare] != b'\n' {
                    after_declare += 1;
                }
                if after_declare < source.len() && source.as_bytes()[after_declare] == b'\n' {
                    after_declare += 1;
                }
                idx = after_declare;
            }
        }

        let rem = &source[idx..];
        let trimmed_rem = rem.trim_start();
        if trimmed_rem.starts_with("namespace ") {
            let offset_to_ns = rem.len() - trimmed_rem.len();
            if let Some(semi_pos) = trimmed_rem.find(';') {
                let mut after_ns = idx + offset_to_ns + semi_pos + 1;
                while after_ns < source.len() && source.as_bytes()[after_ns] != b'\n' {
                    after_ns += 1;
                }
                if after_ns < source.len() && source.as_bytes()[after_ns] == b'\n' {
                    after_ns += 1;
                }
                return after_ns;
            }
        }

        idx
    }
}

// =========================================================================
// Step 0.52: Migrate legacy PDO prepared query sequences to DB::select(...)
// =========================================================================

fn skip_whitespace_and_comments_at(source: &str, mask: &[bool], mut pos: usize) -> usize {
    let bytes = source.as_bytes();
    let n = bytes.len();
    while pos < n {
        if bytes[pos].is_ascii_whitespace() {
            pos += 1;
        } else if !mask[pos] {
            let mut start_of_run = pos;
            while start_of_run > 0 && !mask[start_of_run - 1] {
                start_of_run -= 1;
            }
            let is_comment = (bytes[start_of_run] == b'/' && start_of_run + 1 < n && (bytes[start_of_run + 1] == b'/' || bytes[start_of_run + 1] == b'*'))
                || bytes[start_of_run] == b'#';
            if is_comment {
                while pos < n && !mask[pos] {
                    pos += 1;
                }
            } else {
                break;
            }
        } else {
            break;
        }
    }
    pos
}

fn find_semicolon_at(source: &str, mask: &[bool], mut pos: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    while pos < n {
        if mask[pos] && bytes[pos] == b';' {
            return Some(pos);
        } else if mask[pos] && !bytes[pos].is_ascii_whitespace() {
            return None;
        }
        pos += 1;
    }
    None
}

/// Migrates legacy PDO prepared query sequences to `DB::select(...)`.
///
/// Converts patterns like:
/// ```php
/// $stmt = $pdo->prepare('SELECT id, total_amount, status FROM orders WHERE user_id = ? ORDER BY id DESC');
/// $stmt->execute([$userId]);
/// $orders = $stmt->fetchAll(PDO::FETCH_ASSOC);
/// ```
/// Into:
/// ```php
/// $orders = DB::select('SELECT id, total_amount, status FROM orders WHERE user_id = ? ORDER BY id DESC', [$userId]);
/// ```
pub fn migrate_pdo_queries(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;

    // Pattern 1: $stmt = $pdo->prepare(...) / $pdo->query(...) followed by execute & fetch
    let re_prep = Regex::new(
        r#"(?m)\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*(?:DB::connection\(\)|(?:\$[a-zA-Z_][a-zA-Z0-9_]*(?:\s*->\s*[a-zA-Z_][a-zA-Z0-9_]*)*))\s*->\s*(prepare|query)\s*\("#
    ).unwrap();

    let mut last_end = 0;

    for caps in re_prep.captures_iter(source) {
        let mat = caps.get(0).unwrap();
        if mat.start() < last_end || !mask[mat.start()] {
            continue;
        }

        let stmt_var = caps.get(1).unwrap().as_str();
        let method = caps.get(2).unwrap().as_str();

        let open_paren_1 = mat.end() - 1;
        let Some(close_paren_1) = find_matching_paren(source, &mask, open_paren_1) else {
            continue;
        };
        let sql_arg = source[open_paren_1 + 1..close_paren_1].trim();

        let Some(semi1_pos) = find_semicolon_at(source, &mask, close_paren_1 + 1) else {
            continue;
        };

        let mut next_pos = semi1_pos + 1;
        let mut execute_args = String::new();
        let mut bound_values = Vec::new();

        if method == "prepare" {
            // Optional zero or more $stmt->bindValue / $stmt->bindParam calls
            loop {
                let p = skip_whitespace_and_comments_at(source, &mask, next_pos);
                if p >= n {
                    break;
                }
                let rem = &source[p..];
                let re_bind = Regex::new(&format!(
                    r#"^\${}\s*->\s*bind(?:Value|Param)\s*\("#,
                    regex::escape(stmt_var)
                )).unwrap();
                if let Some(m_bind) = re_bind.find(rem) {
                    let bind_open = p + m_bind.end() - 1;
                    if let Some(bind_close) = find_matching_paren(source, &mask, bind_open) {
                        if let Some(semi_bind) = find_semicolon_at(source, &mask, bind_close + 1) {
                            let bind_args_str = &source[bind_open + 1..bind_close];
                            let parts = split_top_level_args(bind_args_str);
                            if parts.len() >= 2 {
                                let key = parts[0].trim();
                                let val = parts[1].trim();
                                bound_values.push((key.to_string(), val.to_string()));
                            }
                            next_pos = semi_bind + 1;
                            continue;
                        }
                    }
                }
                break;
            }

            // $stmt->execute(...) call
            let p = skip_whitespace_and_comments_at(source, &mask, next_pos);
            if p >= n {
                continue;
            }
            let rem = &source[p..];
            let re_exec = Regex::new(&format!(
                r#"^\${}\s*->\s*execute\s*\("#,
                regex::escape(stmt_var)
            )).unwrap();
            if let Some(m_exec) = re_exec.find(rem) {
                let exec_open = p + m_exec.end() - 1;
                let Some(exec_close) = find_matching_paren(source, &mask, exec_open) else {
                    continue;
                };
                let Some(semi_exec) = find_semicolon_at(source, &mask, exec_close + 1) else {
                    continue;
                };
                execute_args = source[exec_open + 1..exec_close].trim().to_string();
                next_pos = semi_exec + 1;
            } else {
                continue;
            }

            if (execute_args.is_empty() || execute_args == "[]" || execute_args == "array()") && !bound_values.is_empty() {
                let all_numeric = bound_values.iter().all(|(k, _)| k.parse::<usize>().is_ok());
                if all_numeric {
                    let vals: Vec<String> = bound_values.iter().map(|(_, v)| v.clone()).collect();
                    execute_args = format!("[{}]", vals.join(", "));
                } else {
                    let pairs: Vec<String> = bound_values.iter().map(|(k, v)| format!("{} => {}", k, v)).collect();
                    execute_args = format!("[{}]", pairs.join(", "));
                }
            }
        }

        // Fetch statement
        let p = skip_whitespace_and_comments_at(source, &mask, next_pos);
        if p >= n {
            continue;
        }
        let rem = &source[p..];
        let re_fetch = Regex::new(&format!(
            r#"^(?:(?:\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*)|(return\s+))?\${}\s*->\s*(fetchAll|fetch|fetchColumn)\s*\("#,
            regex::escape(stmt_var)
        )).unwrap();
        let Some(caps_fetch) = re_fetch.captures(rem) else {
            continue;
        };
        let m_fetch = caps_fetch.get(0).unwrap();
        let fetch_open = p + m_fetch.end() - 1;
        let Some(fetch_close) = find_matching_paren(source, &mask, fetch_open) else {
            continue;
        };
        let Some(semi_fetch) = find_semicolon_at(source, &mask, fetch_close + 1) else {
            continue;
        };
        let block_end = semi_fetch + 1;

        let res_var = caps_fetch.get(1).map(|m| m.as_str());
        let is_return = caps_fetch.get(2).is_some();
        let fetch_method = caps_fetch.get(3).unwrap().as_str();
        let is_single = fetch_method == "fetch" || fetch_method == "fetchColumn";

        let select_call = if execute_args.is_empty() || execute_args == "[]" || execute_args == "array()" {
            format!("DB::select({})", sql_arg)
        } else {
            format!("DB::select({}, {})", sql_arg, execute_args)
        };

        let val_expr = if is_single {
            format!("{}[0] ?? null", select_call)
        } else {
            select_call
        };

        let replacement = if is_return {
            format!("return {};", val_expr)
        } else if let Some(rv) = res_var {
            format!("${} = {};", rv, val_expr)
        } else {
            format!("{};", val_expr)
        };

        edits.push(TextEdit {
            start: mat.start(),
            end: block_end,
            replacement,
        });
        last_end = block_end;
        count += 1;
    }

    // Pattern 2: Chained $orders = $pdo->query($sql)->fetchAll(...)
    let mut chained_edits = Vec::new();
    let re_chained = Regex::new(
        r#"(?m)(?:(?:\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*)|(return\s+))?(?:\$[a-zA-Z_][a-zA-Z0-9_]*(?:\s*->\s*[a-zA-Z_][a-zA-Z0-9_]*)*)\s*->\s*query\s*\("#
    ).unwrap();

    for caps in re_chained.captures_iter(source) {
        let mat = caps.get(0).unwrap();
        if !mask[mat.start()] {
            continue;
        }

        if edits.iter().any(|e| mat.start() >= e.start && mat.start() < e.end) {
            continue;
        }

        let open_paren = mat.end() - 1;
        let Some(close_paren) = find_matching_paren(source, &mask, open_paren) else {
            continue;
        };
        let sql_arg = source[open_paren + 1..close_paren].trim();

        let after_close = close_paren + 1;
        let rem = &source[after_close..];
        let re_chained_fetch = Regex::new(r#"^\s*->\s*(fetchAll|fetch|fetchColumn)\s*\("#).unwrap();
        let Some(caps_f) = re_chained_fetch.captures(rem) else {
            continue;
        };
        let m_cf = caps_f.get(0).unwrap();
        let fetch_open = after_close + m_cf.end() - 1;
        let Some(fetch_close) = find_matching_paren(source, &mask, fetch_open) else {
            continue;
        };
        let Some(semi) = find_semicolon_at(source, &mask, fetch_close + 1) else {
            continue;
        };

        let res_var = caps.get(1).map(|m| m.as_str());
        let is_return = caps.get(2).is_some();
        let fetch_method = caps_f.get(1).unwrap().as_str();
        let is_single = fetch_method == "fetch" || fetch_method == "fetchColumn";

        let select_call = format!("DB::select({})", sql_arg);
        let val_expr = if is_single {
            format!("{}[0] ?? null", select_call)
        } else {
            select_call
        };

        let replacement = if is_return {
            format!("return {};", val_expr)
        } else if let Some(rv) = res_var {
            format!("${} = {};", rv, val_expr)
        } else {
            format!("{};", val_expr)
        };

        chained_edits.push(TextEdit {
            start: mat.start(),
            end: semi + 1,
            replacement,
        });
        count += 1;
    }

    edits.extend(chained_edits);
    edits.sort_by(|a, b| b.start.cmp(&a.start));

    let mut current = source.to_string();
    for edit in edits {
        current.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (current, count)
}

// =========================================================================

/// Strips redundant `declare(...)` directive statements and blocks from PHP source code.
///
/// Automatically removes:
/// - `declare(strict_types=1);`
/// - `declare(ticks=1);`
/// - `declare(encoding=...);`
/// - Combined directives: `declare(strict_types=1, ticks=1);`
/// - Block forms: `declare(...) { ... }` or `declare(...): ... enddeclare;`
///
/// Directives inside comments or strings are preserved intact.
pub fn strip_declare_statements(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        // Must be at a word boundary
        if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
            i += 1;
            continue;
        }

        // Match "declare" case-insensitively
        if i + 7 <= n && bytes[i..i + 7].eq_ignore_ascii_case(b"declare") {
            let after_word = i + 7;
            if after_word < n && (bytes[after_word].is_ascii_alphanumeric() || bytes[after_word] == b'_') {
                i = after_word;
                continue;
            }

            // Skip whitespace up to '('
            let mut p = after_word;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'(' {
                // Find matching ')'
                let mut depth = 0;
                let mut close_paren = None;
                let mut cur = p;
                while cur < n {
                    if mask[cur] {
                        if bytes[cur] == b'(' {
                            depth += 1;
                        } else if bytes[cur] == b')' {
                            depth -= 1;
                            if depth == 0 {
                                close_paren = Some(cur);
                                break;
                            }
                        }
                    }
                    cur += 1;
                }

                if let Some(cp) = close_paren {
                    let mut after_p = cp + 1;
                    while after_p < n && (bytes[after_p] == b' ' || bytes[after_p] == b'\t' || bytes[after_p] == b'\r' || bytes[after_p] == b'\n') {
                        after_p += 1;
                    }

                    if after_p < n && bytes[after_p] == b';' {
                        // Statement form: declare(...);
                        let after_semi = after_p + 1;

                        // Check line before 'declare'
                        let mut line_start = i;
                        while line_start > 0 && bytes[line_start - 1] != b'\n' {
                            line_start -= 1;
                        }
                        let only_ws_before = bytes[line_start..i].iter().all(|&b| b == b' ' || b == b'\t');

                        // Check line after ';'
                        let mut line_end = after_semi;
                        while line_end < n && (bytes[line_end] == b' ' || bytes[line_end] == b'\t') {
                            line_end += 1;
                        }
                        // If followed by single-line comment on the same line, consume it as well
                        if (line_end + 1 < n && bytes[line_end] == b'/' && bytes[line_end + 1] == b'/')
                            || (line_end < n && bytes[line_end] == b'#')
                        {
                            while line_end < n && bytes[line_end] != b'\n' {
                                line_end += 1;
                            }
                        }

                        let only_ws_after = line_end == n || bytes[line_end] == b'\r' || bytes[line_end] == b'\n';

                        if only_ws_before && only_ws_after {
                            // Entire line is just the declare statement
                            let mut full_end = line_end;
                            if full_end < n && bytes[full_end] == b'\r' {
                                full_end += 1;
                            }
                            if full_end < n && bytes[full_end] == b'\n' {
                                full_end += 1;
                            }
                            edits.push(TextEdit {
                                start: line_start,
                                end: full_end,
                                replacement: String::new(),
                            });
                        } else if only_ws_before && !only_ws_after {
                            // Code follows on the same line: declare(...); $x = 1;
                            edits.push(TextEdit {
                                start: line_start,
                                end: line_end,
                                replacement: String::new(),
                            });
                        } else if !only_ws_before && only_ws_after {
                            // Something precedes on the line, e.g. <?php declare(...);
                            let mut start = i;
                            while start > line_start && (bytes[start - 1] == b' ' || bytes[start - 1] == b'\t') {
                                start -= 1;
                            }
                            let mut full_end = line_end;
                            if full_end < n && bytes[full_end] == b'\r' {
                                full_end += 1;
                            }
                            if full_end < n && bytes[full_end] == b'\n' {
                                full_end += 1;
                            }
                            let rep = if bytes[line_start..start].ends_with(b"<?php") || bytes[line_start..start].ends_with(b"<?") {
                                "\n".to_string()
                            } else {
                                String::new()
                            };
                            edits.push(TextEdit {
                                start,
                                end: full_end,
                                replacement: rep,
                            });
                        } else {
                            // Code before and after on the same line: foo(); declare(...); bar();
                            let mut start = i;
                            while start > line_start && (bytes[start - 1] == b' ' || bytes[start - 1] == b'\t') {
                                start -= 1;
                            }
                            let rep = if bytes[line_start..start].ends_with(b"<?php") || bytes[line_start..start].ends_with(b"<?") {
                                "\n".to_string()
                            } else {
                                " ".to_string()
                            };
                            edits.push(TextEdit {
                                start,
                                end: line_end,
                                replacement: rep,
                            });
                        }

                        count += 1;
                        i = after_semi;
                        continue;
                    } else if after_p < n && bytes[after_p] == b'{' {
                        // Block form: declare(...) { ... }
                        let brace_start = after_p;
                        let mut b_depth = 0;
                        let mut close_brace = None;
                        let mut b_cur = brace_start;
                        while b_cur < n {
                            if mask[b_cur] {
                                if bytes[b_cur] == b'{' {
                                    b_depth += 1;
                                } else if bytes[b_cur] == b'}' {
                                    b_depth -= 1;
                                    if b_depth == 0 {
                                        close_brace = Some(b_cur);
                                        break;
                                    }
                                }
                            }
                            b_cur += 1;
                        }

                        if let Some(cb) = close_brace {
                            let mut line_start = i;
                            while line_start > 0 && bytes[line_start - 1] != b'\n' {
                                line_start -= 1;
                            }
                            let only_ws_before = bytes[line_start..i].iter().all(|&b| b == b' ' || b == b'\t');
                            let mut after_open_brace = brace_start + 1;
                            while after_open_brace < n && (bytes[after_open_brace] == b' ' || bytes[after_open_brace] == b'\t') {
                                after_open_brace += 1;
                            }
                            let only_ws_after = after_open_brace == n || bytes[after_open_brace] == b'\r' || bytes[after_open_brace] == b'\n';

                            if only_ws_before && only_ws_after {
                                let mut full_end = after_open_brace;
                                if full_end < n && bytes[full_end] == b'\r' { full_end += 1; }
                                if full_end < n && bytes[full_end] == b'\n' { full_end += 1; }
                                edits.push(TextEdit {
                                    start: line_start,
                                    end: full_end,
                                    replacement: String::new(),
                                });
                            } else {
                                edits.push(TextEdit {
                                    start: i,
                                    end: after_open_brace,
                                    replacement: String::new(),
                                });
                            }

                            // Remove closing '}'
                            let mut cb_line_start = cb;
                            while cb_line_start > 0 && bytes[cb_line_start - 1] != b'\n' {
                                cb_line_start -= 1;
                            }
                            let cb_ws_before = bytes[cb_line_start..cb].iter().all(|&b| b == b' ' || b == b'\t');
                            let mut cb_line_end = cb + 1;
                            while cb_line_end < n && (bytes[cb_line_end] == b' ' || bytes[cb_line_end] == b'\t') {
                                cb_line_end += 1;
                            }
                            let cb_ws_after = cb_line_end == n || bytes[cb_line_end] == b'\r' || bytes[cb_line_end] == b'\n';

                            if cb_ws_before && cb_ws_after {
                                let mut full_end = cb_line_end;
                                if full_end < n && bytes[full_end] == b'\r' { full_end += 1; }
                                if full_end < n && bytes[full_end] == b'\n' { full_end += 1; }
                                edits.push(TextEdit {
                                    start: cb_line_start,
                                    end: full_end,
                                    replacement: String::new(),
                                });
                            } else {
                                edits.push(TextEdit {
                                    start: cb,
                                    end: cb_line_end,
                                    replacement: String::new(),
                                });
                            }

                            count += 1;
                            i = brace_start + 1;
                            continue;
                        }
                    } else if after_p < n && bytes[after_p] == b':' {
                        // Alternative block form: declare(...): ... enddeclare;
                        let colon_pos = after_p;
                        let mut ed_pos = None;
                        let mut ed_end = None;
                        let mut c_search = colon_pos + 1;
                        while c_search + 10 <= n {
                            if mask[c_search] && bytes[c_search..c_search + 10].eq_ignore_ascii_case(b"enddeclare") {
                                let mut after_ed = c_search + 10;
                                while after_ed < n && (bytes[after_ed] == b' ' || bytes[after_ed] == b'\t') {
                                    after_ed += 1;
                                }
                                if after_ed < n && bytes[after_ed] == b';' {
                                    ed_pos = Some(c_search);
                                    ed_end = Some(after_ed + 1);
                                    break;
                                }
                            }
                            c_search += 1;
                        }

                        if let (Some(ed_start), Some(ed_finish)) = (ed_pos, ed_end) {
                            let mut line_start = i;
                            while line_start > 0 && bytes[line_start - 1] != b'\n' {
                                line_start -= 1;
                            }
                            let only_ws_before = bytes[line_start..i].iter().all(|&b| b == b' ' || b == b'\t');
                            let mut after_colon = colon_pos + 1;
                            while after_colon < n && (bytes[after_colon] == b' ' || bytes[after_colon] == b'\t') {
                                after_colon += 1;
                            }
                            let only_ws_after = after_colon == n || bytes[after_colon] == b'\r' || bytes[after_colon] == b'\n';

                            if only_ws_before && only_ws_after {
                                let mut full_end = after_colon;
                                if full_end < n && bytes[full_end] == b'\r' { full_end += 1; }
                                if full_end < n && bytes[full_end] == b'\n' { full_end += 1; }
                                edits.push(TextEdit {
                                    start: line_start,
                                    end: full_end,
                                    replacement: String::new(),
                                });
                            } else {
                                edits.push(TextEdit {
                                    start: i,
                                    end: after_colon,
                                    replacement: String::new(),
                                });
                            }

                            // Remove enddeclare;
                            let mut ed_line_start = ed_start;
                            while ed_line_start > 0 && bytes[ed_line_start - 1] != b'\n' {
                                ed_line_start -= 1;
                            }
                            let ed_ws_before = bytes[ed_line_start..ed_start].iter().all(|&b| b == b' ' || b == b'\t');
                            let mut ed_line_end = ed_finish;
                            while ed_line_end < n && (bytes[ed_line_end] == b' ' || bytes[ed_line_end] == b'\t') {
                                ed_line_end += 1;
                            }
                            let ed_ws_after = ed_line_end == n || bytes[ed_line_end] == b'\r' || bytes[ed_line_end] == b'\n';

                            if ed_ws_before && ed_ws_after {
                                let mut full_end = ed_line_end;
                                if full_end < n && bytes[full_end] == b'\r' { full_end += 1; }
                                if full_end < n && bytes[full_end] == b'\n' { full_end += 1; }
                                edits.push(TextEdit {
                                    start: ed_line_start,
                                    end: full_end,
                                    replacement: String::new(),
                                });
                            } else {
                                edits.push(TextEdit {
                                    start: ed_start,
                                    end: ed_line_end,
                                    replacement: String::new(),
                                });
                            }

                            count += 1;
                            i = colon_pos + 1;
                            continue;
                        }
                    }
                }
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    // Sort edits descending by start offset
    edits.sort_by(|a, b| b.start.cmp(&a.start));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    // Collapse multiple consecutive blank lines leaving at most one blank line
    while result.contains("\n\n\n") {
        result = result.replace("\n\n\n", "\n\n");
    }
    while result.contains("\r\n\r\n\r\n") {
        result = result.replace("\r\n\r\n\r\n", "\r\n\r\n");
    }

    (result, count)
}

// =========================================================================
// Step 1: Strip error_reporting(...) Calls
// =========================================================================

/// Strips legacy PHP `error_reporting(...)` calls:
/// - `error_reporting(E_ALL);`
/// - `error_reporting(0);`
/// - `error_reporting(E_ALL & ~E_NOTICE);`
/// - `error_reporting();`
/// - `\error_reporting(E_ALL);`
/// - `@error_reporting(0);`
///
/// Preserves:
/// - Method calls: `$obj->error_reporting(...)`, `$obj?->error_reporting(...)`
/// - Static calls: `Config::error_reporting(...)`
/// - Function declarations: `function error_reporting(...)`
/// - Variable functions: `$error_reporting(...)`
/// - Occurrences inside strings and comments
pub fn strip_error_reporting(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    let has_php_tags = source.contains("<?php")
        || source.contains("<?=")
        || source.contains("<? ")
        || source.contains("<?\n")
        || source.contains("<?\r");

    let mut in_php = !has_php_tags;

    while i < n {
        if has_php_tags {
            if !in_php {
                if bytes[i..].starts_with(b"<?php") {
                    in_php = true;
                    i += 5;
                    continue;
                } else if bytes[i..].starts_with(b"<?=") {
                    in_php = true;
                    i += 3;
                    continue;
                } else if bytes[i..].starts_with(b"<?") && (i + 2 == n || bytes[i + 2] == b' ' || bytes[i + 2] == b'\t' || bytes[i + 2] == b'\r' || bytes[i + 2] == b'\n') {
                    in_php = true;
                    i += 2;
                    continue;
                }
            } else if mask[i] && bytes[i..].starts_with(b"?>") {
                in_php = false;
                i += 2;
                continue;
            }
        }

        if !in_php || !mask[i] {
            i += 1;
            continue;
        }

        // Optional leading prefix: '@', '\', or '@\'
        let prefix_start = i;
        let mut p_start = i;
        if bytes[p_start] == b'@' {
            p_start += 1;
            while p_start < n && (bytes[p_start] == b' ' || bytes[p_start] == b'\t') {
                p_start += 1;
            }
        }
        if p_start < n && bytes[p_start] == b'\\' {
            p_start += 1;
        }

        // Word boundary check before start
        if prefix_start > 0 {
            let prev = bytes[prefix_start - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$' || prev >= 0x80 {
                i += 1;
                continue;
            }
        }

        // Match "error_reporting" case-insensitively (15 bytes)
        let word = "error_reporting";
        if p_start + word.len() <= n && bytes[p_start..p_start + word.len()].eq_ignore_ascii_case(word.as_bytes()) {
            let after_word = p_start + word.len();

            // Word boundary check after
            if after_word < n && (bytes[after_word].is_ascii_alphanumeric() || bytes[after_word] == b'_' || bytes[after_word] >= 0x80) {
                i = after_word;
                continue;
            }

            // Check what precedes (skipping whitespace backwards before prefix_start)
            let mut b_idx = prefix_start;
            while b_idx > 0 && (bytes[b_idx - 1] == b' ' || bytes[b_idx - 1] == b'\t' || bytes[b_idx - 1] == b'\r' || bytes[b_idx - 1] == b'\n') {
                b_idx -= 1;
            }

            // Reject method calls, static calls, nullsafe calls, variable calls
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"::" {
                i = after_word;
                continue;
            }
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"->" {
                i = after_word;
                continue;
            }
            if b_idx >= 3 && &bytes[b_idx - 3..b_idx] == b"?->" {
                i = after_word;
                continue;
            }
            if b_idx >= 1 && bytes[b_idx - 1] == b'$' {
                i = after_word;
                continue;
            }

            // Reject function definition: function error_reporting(...)
            let before_trimmed = source[..b_idx].trim_end();
            if before_trimmed.ends_with("function") {
                let prefix_len = before_trimmed.len() - "function".len();
                if prefix_len == 0 || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric() && source.as_bytes()[prefix_len - 1] != b'_') {
                    i = after_word;
                    continue;
                }
            }
            if before_trimmed.ends_with('&') {
                let before_amp = before_trimmed[..before_trimmed.len() - 1].trim_end();
                if before_amp.ends_with("function") {
                    let prefix_len = before_amp.len() - "function".len();
                    if prefix_len == 0 || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric() && source.as_bytes()[prefix_len - 1] != b'_') {
                        i = after_word;
                        continue;
                    }
                }
            }

            // Skip whitespace up to '('
            let mut p = after_word;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'(' && mask[p] {
                // Find matching ')'
                let mut depth = 0;
                let mut close_paren = None;
                let mut cur = p;
                while cur < n {
                    if mask[cur] {
                        if bytes[cur] == b'(' {
                            depth += 1;
                        } else if bytes[cur] == b')' {
                            depth -= 1;
                            if depth == 0 {
                                close_paren = Some(cur);
                                break;
                            }
                        }
                    }
                    cur += 1;
                }

                if let Some(cp) = close_paren {
                    let mut after_cp = cp + 1;
                    while after_cp < n && (bytes[after_cp] == b' ' || bytes[after_cp] == b'\t' || bytes[after_cp] == b'\r' || bytes[after_cp] == b'\n') {
                        after_cp += 1;
                    }

                    // Check if followed by ';' or '?>'
                    let has_semi = after_cp < n && bytes[after_cp] == b';';
                    let after_stmt = if has_semi {
                        after_cp + 1
                    } else if after_cp + 1 < n && bytes[after_cp..].starts_with(b"?>") {
                        after_cp
                    } else {
                        // Expression context: remove error_reporting(...) call
                        cp + 1
                    };

                    if has_semi {
                        // Standalone statement: check whitespace before and after to cleanly remove line
                        let mut line_start = prefix_start;
                        while line_start > 0 && bytes[line_start - 1] != b'\n' {
                            line_start -= 1;
                        }
                        let only_ws_before = bytes[line_start..prefix_start].iter().all(|&b| b == b' ' || b == b'\t');

                        let mut line_end = after_stmt;
                        while line_end < n && (bytes[line_end] == b' ' || bytes[line_end] == b'\t') {
                            line_end += 1;
                        }
                        // If followed by single-line comment on the same line, consume it as well
                        if (line_end + 1 < n && bytes[line_end] == b'/' && bytes[line_end + 1] == b'/')
                            || (line_end < n && bytes[line_end] == b'#')
                        {
                            while line_end < n && bytes[line_end] != b'\n' {
                                line_end += 1;
                            }
                        }

                        let only_ws_after = line_end == n || bytes[line_end] == b'\r' || bytes[line_end] == b'\n';

                        if only_ws_before && only_ws_after {
                            // Entire line is just the error_reporting statement
                            let mut full_end = line_end;
                            if full_end < n && bytes[full_end] == b'\r' {
                                full_end += 1;
                            }
                            if full_end < n && bytes[full_end] == b'\n' {
                                full_end += 1;
                            }
                            edits.push(TextEdit {
                                start: line_start,
                                end: full_end,
                                replacement: String::new(),
                            });
                        } else if only_ws_before && !only_ws_after {
                            // Code follows on the same line: error_reporting(0); $x = 1;
                            edits.push(TextEdit {
                                start: line_start,
                                end: line_end,
                                replacement: String::new(),
                            });
                        } else if !only_ws_before && only_ws_after {
                            // Something precedes on line: <?php error_reporting(0);
                            let mut start_pos = prefix_start;
                            while start_pos > line_start && (bytes[start_pos - 1] == b' ' || bytes[start_pos - 1] == b'\t') {
                                start_pos -= 1;
                            }
                            let mut full_end = line_end;
                            if full_end < n && bytes[full_end] == b'\r' {
                                full_end += 1;
                            }
                            if full_end < n && bytes[full_end] == b'\n' {
                                full_end += 1;
                            }
                            let rep = if bytes[line_start..start_pos].ends_with(b"<?php")
                                || bytes[line_start..start_pos].ends_with(b"<?=")
                                || bytes[line_start..start_pos].ends_with(b"<?")
                            {
                                "\n".to_string()
                            } else {
                                String::new()
                            };
                            edits.push(TextEdit {
                                start: start_pos,
                                end: full_end,
                                replacement: rep,
                            });
                        } else {
                            // Both preceded and followed by code on the same line
                            let mut start_pos = prefix_start;
                            while start_pos > line_start && (bytes[start_pos - 1] == b' ' || bytes[start_pos - 1] == b'\t') {
                                start_pos -= 1;
                            }
                            edits.push(TextEdit {
                                start: start_pos,
                                end: line_end,
                                replacement: " ".to_string(),
                            });
                        }
                    } else {
                        // Without semicolon (e.g. before closing tag ?>)
                        edits.push(TextEdit {
                            start: prefix_start,
                            end: after_stmt,
                            replacement: String::new(),
                        });
                    }

                    count += 1;
                    i = after_stmt;
                    continue;
                }
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    // Collapse multiple consecutive blank lines leaving at most one blank line
    while result.contains("\n\n\n") {
        result = result.replace("\n\n\n", "\n\n");
    }
    while result.contains("\r\n\r\n\r\n") {
        result = result.replace("\r\n\r\n\r\n", "\r\n\r\n");
    }

    (result, count)
}

// =========================================================================
// Step 2: Comment Legacy ini_set(...) Calls
// =========================================================================

/// Comments out legacy PHP `ini_set(...)` configuration calls everywhere, preserving the line:
/// - `ini_set('display_errors', '0');` -> `// ini_set('display_errors', '0');`
/// - `@ini_set('display_errors', '0');` -> `// ini_set('display_errors', '0');`
/// - `\ini_set('display_errors', '0');` -> `// ini_set('display_errors', '0');`
/// - `@\ini_set('display_errors', '0');` -> `// ini_set('display_errors', '0');`
/// - `    ini_set('memory_limit', '512M');` -> `    // ini_set('memory_limit', '512M');`
///
/// Preserves:
/// - Method calls: `$obj->ini_set(...)`, `$obj?->ini_set(...)`
/// - Static calls: `Config::ini_set(...)`
/// - Function definitions: `function ini_set(...)`
/// - Variable functions: `$ini_set(...)`
/// - Calls already inside comments or strings
pub fn comment_ini_set_calls(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    let has_php_tags = source.contains("<?php")
        || source.contains("<?=")
        || source.contains("<? ")
        || source.contains("<?\n")
        || source.contains("<?\r");

    let mut in_php = !has_php_tags;

    while i < n {
        if has_php_tags {
            if !in_php {
                if bytes[i..].starts_with(b"<?php") {
                    in_php = true;
                    i += 5;
                    continue;
                } else if bytes[i..].starts_with(b"<?=") {
                    in_php = true;
                    i += 3;
                    continue;
                } else if bytes[i..].starts_with(b"<?") && (i + 2 == n || bytes[i + 2] == b' ' || bytes[i + 2] == b'\t' || bytes[i + 2] == b'\r' || bytes[i + 2] == b'\n') {
                    in_php = true;
                    i += 2;
                    continue;
                }
            } else if mask[i] && bytes[i..].starts_with(b"?>") {
                in_php = false;
                i += 2;
                continue;
            }
        }

        if !in_php || !mask[i] {
            i += 1;
            continue;
        }

        // Optional leading prefix: '@', '\', or '@\'
        let prefix_start = i;
        let mut p_start = i;
        if bytes[p_start] == b'@' {
            p_start += 1;
            while p_start < n && (bytes[p_start] == b' ' || bytes[p_start] == b'\t') {
                p_start += 1;
            }
        }
        if p_start < n && bytes[p_start] == b'\\' {
            p_start += 1;
        }

        // Word boundary check before start
        if prefix_start > 0 {
            let prev = bytes[prefix_start - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$' || prev >= 0x80 {
                i += 1;
                continue;
            }
        }

        // Match "ini_set" case-insensitively (7 bytes)
        let word = "ini_set";
        if p_start + word.len() <= n && bytes[p_start..p_start + word.len()].eq_ignore_ascii_case(word.as_bytes()) {
            let after_word = p_start + word.len();

            // Word boundary check after
            if after_word < n && (bytes[after_word].is_ascii_alphanumeric() || bytes[after_word] == b'_' || bytes[after_word] >= 0x80) {
                i = after_word;
                continue;
            }

            // Check what precedes (skipping whitespace backwards before prefix_start)
            let mut b_idx = prefix_start;
            while b_idx > 0 && (bytes[b_idx - 1] == b' ' || bytes[b_idx - 1] == b'\t' || bytes[b_idx - 1] == b'\r' || bytes[b_idx - 1] == b'\n') {
                b_idx -= 1;
            }

            // Reject method calls, static calls, nullsafe calls, variable calls
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"::" {
                i = after_word;
                continue;
            }
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"->" {
                i = after_word;
                continue;
            }
            if b_idx >= 3 && &bytes[b_idx - 3..b_idx] == b"?->" {
                i = after_word;
                continue;
            }
            if b_idx >= 1 && bytes[b_idx - 1] == b'$' {
                i = after_word;
                continue;
            }

            // Reject function definition: function ini_set(...)
            let before_trimmed = source[..b_idx].trim_end();
            if before_trimmed.ends_with("function") {
                let prefix_len = before_trimmed.len() - "function".len();
                if prefix_len == 0 || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric() && source.as_bytes()[prefix_len - 1] != b'_') {
                    i = after_word;
                    continue;
                }
            }

            // Skip whitespace up to '('
            let mut p = after_word;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'(' && mask[p] {
                // Find matching ')'
                let mut depth = 0;
                let mut close_paren = None;
                let mut cur = p;
                while cur < n {
                    if mask[cur] {
                        if bytes[cur] == b'(' {
                            depth += 1;
                        } else if bytes[cur] == b')' {
                            depth -= 1;
                            if depth == 0 {
                                close_paren = Some(cur);
                                break;
                            }
                        }
                    }
                    cur += 1;
                }

                if let Some(cp) = close_paren {
                    let mut after_cp = cp + 1;
                    while after_cp < n && (bytes[after_cp] == b' ' || bytes[after_cp] == b'\t' || bytes[after_cp] == b'\r' || bytes[after_cp] == b'\n') {
                        after_cp += 1;
                    }

                    // Check if followed by ';'
                    let has_semi = after_cp < n && bytes[after_cp] == b';';
                    let after_stmt = if has_semi {
                        after_cp + 1
                    } else {
                        cp + 1
                    };

                    // Check whitespace before prefix_start on the current line
                    let mut line_start = prefix_start;
                    while line_start > 0 && bytes[line_start - 1] != b'\n' {
                        line_start -= 1;
                    }
                    let only_ws_before = bytes[line_start..prefix_start].iter().all(|&b| b == b' ' || b == b'\t');

                    // Check trailing content on the same line after after_stmt
                    let mut line_end = after_stmt;
                    while line_end < n && (bytes[line_end] == b' ' || bytes[line_end] == b'\t') {
                        line_end += 1;
                    }
                    if (line_end + 1 < n && bytes[line_end] == b'/' && bytes[line_end + 1] == b'/')
                        || (line_end < n && bytes[line_end] == b'#')
                    {
                        while line_end < n && bytes[line_end] != b'\n' {
                            line_end += 1;
                        }
                    }
                    let only_ws_after = line_end == n || bytes[line_end] == b'\r' || bytes[line_end] == b'\n';

                    let stmt_code = &source[p_start..after_stmt];
                    let commented_lines: Vec<String> = stmt_code
                        .lines()
                        .enumerate()
                        .map(|(_, l)| {
                            format!("// {}", l)
                        })
                        .collect();
                    let replacement_text = commented_lines.join("\n");

                    if only_ws_before {
                        if only_ws_after {
                            // Standalone line: replace from prefix_start to after_stmt
                            edits.push(TextEdit {
                                start: prefix_start,
                                end: after_stmt,
                                replacement: replacement_text,
                            });
                        } else {
                            // Code follows on the same line: ini_set(...); $x = 1;
                            edits.push(TextEdit {
                                start: prefix_start,
                                end: line_end,
                                replacement: format!("{}\n", replacement_text),
                            });
                        }
                    } else {
                        // Preceded by something on the line: e.g. <?php ini_set(...) or foo(); ini_set(...)
                        let before_text = &source[line_start..prefix_start];
                        if before_text.ends_with("<?php ") || before_text.ends_with("<?php\t") {
                            let start_edit = line_start + 5;
                            edits.push(TextEdit {
                                start: start_edit,
                                end: after_stmt,
                                replacement: format!("\n// {}", stmt_code),
                            });
                        } else if before_text.ends_with("<?php") || before_text.ends_with("<?=") || before_text.ends_with("<?") {
                            edits.push(TextEdit {
                                start: prefix_start,
                                end: after_stmt,
                                replacement: format!("\n// {}", stmt_code),
                            });
                        } else {
                            edits.push(TextEdit {
                                start: prefix_start,
                                end: after_stmt,
                                replacement: format!("\n// {}", stmt_code),
                            });
                        }
                    }

                    count += 1;
                    i = after_stmt;
                    continue;
                }
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

/// Comment out legacy `error_reporting(...)` calls (`// error_reporting(...);`).
///
/// Handles:
/// - `@error_reporting(...)` and `\error_reporting(...)`
/// - Multi-line calls: comments out all lines of the call
/// - Standalone calls and statements with inline comments
/// - Preserves string literals, comments, method calls ($obj->error_reporting()),
///   static calls (Config::error_reporting()), and function definitions.
pub fn comment_error_reporting_calls(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    let has_php_tags = source.contains("<?php")
        || source.contains("<?=")
        || source.contains("<? ")
        || source.contains("<?\n")
        || source.contains("<?\r");

    let mut in_php = !has_php_tags;

    while i < n {
        if has_php_tags {
            if !in_php {
                if bytes[i..].starts_with(b"<?php") {
                    in_php = true;
                    i += 5;
                    continue;
                } else if bytes[i..].starts_with(b"<?=") {
                    in_php = true;
                    i += 3;
                    continue;
                } else if bytes[i..].starts_with(b"<?") && (i + 2 == n || bytes[i + 2] == b' ' || bytes[i + 2] == b'\t' || bytes[i + 2] == b'\r' || bytes[i + 2] == b'\n') {
                    in_php = true;
                    i += 2;
                    continue;
                }
            } else if mask[i] && bytes[i..].starts_with(b"?>") {
                in_php = false;
                i += 2;
                continue;
            }
        }

        if !in_php || !mask[i] {
            i += 1;
            continue;
        }

        // Optional leading prefix: '@', '\', or '@\'
        let prefix_start = i;
        let mut p_start = i;
        if bytes[p_start] == b'@' {
            p_start += 1;
            while p_start < n && (bytes[p_start] == b' ' || bytes[p_start] == b'\t') {
                p_start += 1;
            }
        }
        if p_start < n && bytes[p_start] == b'\\' {
            p_start += 1;
        }

        // Word boundary check before start
        if prefix_start > 0 {
            let prev = bytes[prefix_start - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$' || prev >= 0x80 {
                i += 1;
                continue;
            }
        }

        // Match "error_reporting" case-insensitively (15 bytes)
        let word = "error_reporting";
        if p_start + word.len() <= n && bytes[p_start..p_start + word.len()].eq_ignore_ascii_case(word.as_bytes()) {
            let after_word = p_start + word.len();

            // Word boundary check after
            if after_word < n && (bytes[after_word].is_ascii_alphanumeric() || bytes[after_word] == b'_' || bytes[after_word] >= 0x80) {
                i = after_word;
                continue;
            }

            // Check what precedes (skipping whitespace backwards before prefix_start)
            let mut b_idx = prefix_start;
            while b_idx > 0 && (bytes[b_idx - 1] == b' ' || bytes[b_idx - 1] == b'\t' || bytes[b_idx - 1] == b'\r' || bytes[b_idx - 1] == b'\n') {
                b_idx -= 1;
            }

            // Reject method calls, static calls, nullsafe calls, variable calls
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"::" {
                i = after_word;
                continue;
            }
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"->" {
                i = after_word;
                continue;
            }
            if b_idx >= 3 && &bytes[b_idx - 3..b_idx] == b"?->" {
                i = after_word;
                continue;
            }
            if b_idx >= 1 && bytes[b_idx - 1] == b'$' {
                i = after_word;
                continue;
            }

            // Reject function definition: function error_reporting(...)
            let before_trimmed = source[..b_idx].trim_end();
            if before_trimmed.ends_with("function") {
                let prefix_len = before_trimmed.len() - "function".len();
                if prefix_len == 0 || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric() && source.as_bytes()[prefix_len - 1] != b'_') {
                    i = after_word;
                    continue;
                }
            }

            // Skip whitespace up to '('
            let mut p = after_word;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'(' && mask[p] {
                // Find matching ')'
                let mut depth = 0;
                let mut close_paren = None;
                let mut cur = p;
                while cur < n {
                    if mask[cur] {
                        if bytes[cur] == b'(' {
                            depth += 1;
                        } else if bytes[cur] == b')' {
                            depth -= 1;
                            if depth == 0 {
                                close_paren = Some(cur);
                                break;
                            }
                        }
                    }
                    cur += 1;
                }

                if let Some(cp) = close_paren {
                    let mut after_cp = cp + 1;
                    while after_cp < n && (bytes[after_cp] == b' ' || bytes[after_cp] == b'\t' || bytes[after_cp] == b'\r' || bytes[after_cp] == b'\n') {
                        after_cp += 1;
                    }

                    // Check if followed by ';'
                    let has_semi = after_cp < n && bytes[after_cp] == b';';
                    let after_stmt = if has_semi {
                        after_cp + 1
                    } else {
                        cp + 1
                    };

                    // Check whitespace before prefix_start on the current line
                    let mut line_start = prefix_start;
                    while line_start > 0 && bytes[line_start - 1] != b'\n' {
                        line_start -= 1;
                    }
                    let only_ws_before = bytes[line_start..prefix_start].iter().all(|&b| b == b' ' || b == b'\t');

                    // Check trailing content on the same line after after_stmt
                    let mut line_end = after_stmt;
                    while line_end < n && (bytes[line_end] == b' ' || bytes[line_end] == b'\t') {
                        line_end += 1;
                    }
                    if (line_end + 1 < n && bytes[line_end] == b'/' && bytes[line_end + 1] == b'/')
                        || (line_end < n && bytes[line_end] == b'#')
                    {
                        while line_end < n && bytes[line_end] != b'\n' {
                            line_end += 1;
                        }
                    }
                    let only_ws_after = line_end == n || bytes[line_end] == b'\r' || bytes[line_end] == b'\n';

                    let stmt_code = &source[p_start..after_stmt];
                    let commented_lines: Vec<String> = stmt_code
                        .lines()
                        .map(|l| format!("// {}", l))
                        .collect();
                    let replacement_text = commented_lines.join("\n");

                    if only_ws_before {
                        if only_ws_after {
                            // Standalone line: replace from prefix_start to after_stmt
                            edits.push(TextEdit {
                                start: prefix_start,
                                end: after_stmt,
                                replacement: replacement_text,
                            });
                        } else {
                            // Code follows on the same line: error_reporting(...); $x = 1;
                            edits.push(TextEdit {
                                start: prefix_start,
                                end: line_end,
                                replacement: format!("{}\n", replacement_text),
                            });
                        }
                    } else {
                        // Preceded by something on the line: e.g. <?php error_reporting(...)
                        let before_text = &source[line_start..prefix_start];
                        if before_text.ends_with("<?php ") || before_text.ends_with("<?php\t") {
                            let start_edit = line_start + 5;
                            edits.push(TextEdit {
                                start: start_edit,
                                end: after_stmt,
                                replacement: format!("\n// {}", stmt_code),
                            });
                        } else {
                            edits.push(TextEdit {
                                start: prefix_start,
                                end: after_stmt,
                                replacement: format!("\n// {}", stmt_code),
                            });
                        }
                    }

                    count += 1;
                    i = after_stmt;
                    continue;
                }
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

// =========================================================================
// Step 3: Replace Parenthesized Type Casts ((int)$x -> int($x))
// =========================================================================

/// Replaces legacy PHP-style parenthesized casts with functional conversions:
/// - `(int)$x` / `(integer)$x` -> `int($x)`
/// - `(string)$x` / `(binary)$x` -> `string($x)`
/// - `(float)$x` / `(double)$x` / `(real)$x` -> `float($x)`
/// - `(bool)$x` / `(boolean)$x` -> `bool($x)`
///
/// Preserves occurrences inside string literals or comments.
pub fn replace_type_casts(source: &str) -> (String, usize) {
    let mut current = source.to_string();
    let mut total_count = 0;

    // Loop until no more casts are found (handles nested/chained casts like `(int)(string)$x`)
    loop {
        let mask = build_code_mask(&current);
        let bytes = current.as_bytes();
        let n = bytes.len();
        let mut edits: Vec<TextEdit> = Vec::new();
        let mut i = 0;

        while i < n {
            if !mask[i] {
                i += 1;
                continue;
            }

            if bytes[i] == b'(' {
                let mut p = i + 1;
                while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                    p += 1;
                }

                let word_start = p;
                while p < n && bytes[p].is_ascii_alphabetic() {
                    p += 1;
                }
                let word = &current[word_start..p];

                while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                    p += 1;
                }

                if p < n && bytes[p] == b')' {
                    let target_type = match word.to_ascii_lowercase().as_str() {
                        "int" | "integer" => "int",
                        "string" | "binary" => "string",
                        "float" | "double" | "real" => "float",
                        "bool" | "boolean" => "bool",
                        "rune" => "rune",
                        _ => {
                            i += 1;
                            continue;
                        }
                    };

                    let close_paren = p;
                    let mut op_start = close_paren + 1;
                    while op_start < n && (bytes[op_start] == b' ' || bytes[op_start] == b'\t' || bytes[op_start] == b'\r' || bytes[op_start] == b'\n') {
                        op_start += 1;
                    }

                    if op_start < n {
                        // Check if immediately followed by another cast (e.g. `(int)(string)$x`).
                        // If so, let the inner cast convert first.
                        let is_another_cast = if bytes[op_start] == b'(' {
                            let mut cp = op_start + 1;
                            while cp < n && (bytes[cp] == b' ' || bytes[cp] == b'\t') {
                                cp += 1;
                            }
                            let ws = cp;
                            while cp < n && bytes[cp].is_ascii_alphabetic() {
                                cp += 1;
                            }
                            let w = current[ws..cp].to_ascii_lowercase();
                            while cp < n && (bytes[cp] == b' ' || bytes[cp] == b'\t') {
                                cp += 1;
                            }
                            cp < n && bytes[cp] == b')' && matches!(w.as_str(), "int" | "integer" | "string" | "binary" | "float" | "double" | "real" | "bool" | "boolean")
                        } else {
                            false
                        };

                        if !is_another_cast {
                            if let Some(op_end) = find_cast_operand_end(&current, &mask, op_start) {
                                if op_end > op_start {
                                    let operand_str = &current[op_start..op_end];
                                    let trimmed = operand_str.trim();

                                    // If operand is already enclosed in balanced parentheses, e.g. `($a + $b)`
                                    let inner = if trimmed.starts_with('(') && trimmed.ends_with(')') && is_balanced_parens(trimmed) {
                                        &trimmed[1..trimmed.len() - 1]
                                    } else {
                                        trimmed
                                    };

                                    let replacement = format!("{}({})", target_type, inner.trim());
                                    edits.push(TextEdit {
                                        start: i,
                                        end: op_end,
                                        replacement,
                                    });

                                    i = op_end;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }

            i += 1;
        }

        if edits.is_empty() {
            break;
        }

        total_count += edits.len();
        edits.sort_by(|a, b| b.start.cmp(&a.start));

        for edit in edits {
            current.replace_range(edit.start..edit.end, &edit.replacement);
        }
    }

    (current, total_count)
}

fn is_balanced_parens(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
        return false;
    }
    let mut depth = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 && idx < bytes.len() - 1 {
                return false;
            }
        }
    }
    depth == 0
}

fn find_cast_operand_end(source: &str, mask: &[bool], start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    if start >= n || !mask[start] {
        return None;
    }

    let mut cur = start;

    // 1. Optional unary prefix operators: +, -, !, @
    while cur < n && mask[cur] && (bytes[cur] == b'+' || bytes[cur] == b'-' || bytes[cur] == b'!' || bytes[cur] == b'@') {
        cur += 1;
        while cur < n && (bytes[cur] == b' ' || bytes[cur] == b'\t' || bytes[cur] == b'\r' || bytes[cur] == b'\n') {
            cur += 1;
        }
    }
    if cur >= n || !mask[cur] {
        return None;
    }

    // 2. Primary term
    if bytes[cur] == b'(' {
        // Parenthesized expression (...)
        let mut depth = 0;
        let mut close_idx = None;
        let mut p = cur;
        while p < n {
            if mask[p] {
                if bytes[p] == b'(' {
                    depth += 1;
                } else if bytes[p] == b')' {
                    depth -= 1;
                    if depth == 0 {
                        close_idx = Some(p + 1);
                        break;
                    }
                }
            }
            p += 1;
        }
        cur = close_idx?;
    } else if bytes[cur] == b'[' {
        // Array literal [...]
        let mut depth = 0;
        let mut close_idx = None;
        let mut p = cur;
        while p < n {
            if mask[p] {
                if bytes[p] == b'[' {
                    depth += 1;
                } else if bytes[p] == b']' {
                    depth -= 1;
                    if depth == 0 {
                        close_idx = Some(p + 1);
                        break;
                    }
                }
            }
            p += 1;
        }
        cur = close_idx?;
    } else if bytes[cur] == b'\'' || bytes[cur] == b'"' || bytes[cur] == b'`' {
        // String literal
        let quote = bytes[cur];
        cur += 1;
        while cur < n {
            if bytes[cur] == b'\\' && cur + 1 < n {
                cur += 2;
                continue;
            }
            if bytes[cur] == quote {
                cur += 1;
                break;
            }
            cur += 1;
        }
    } else if bytes[cur] == b'$' {
        // Variable: $foo, $$foo
        cur += 1;
        while cur < n && bytes[cur] == b'$' {
            cur += 1;
        }
        if cur < n && (bytes[cur].is_ascii_alphabetic() || bytes[cur] == b'_' || bytes[cur] >= 0x80) {
            cur += 1;
            while cur < n && (bytes[cur].is_ascii_alphanumeric() || bytes[cur] == b'_' || bytes[cur] >= 0x80) {
                cur += 1;
            }
        } else {
            return None;
        }
    } else if bytes[cur].is_ascii_digit() {
        // Numeric literal: 123, 123.45, 0x1a
        while cur < n && (bytes[cur].is_ascii_alphanumeric() || bytes[cur] == b'.' || bytes[cur] == b'_') {
            cur += 1;
        }
    } else if bytes[cur].is_ascii_alphabetic() || bytes[cur] == b'_' || bytes[cur] == b'\\' || bytes[cur] >= 0x80 {
        // Identifier / function name / class name / true / false / null
        while cur < n && (bytes[cur].is_ascii_alphanumeric() || bytes[cur] == b'_' || bytes[cur] == b'\\' || bytes[cur] >= 0x80) {
            cur += 1;
        }
    } else {
        return None;
    }

    // 3. Postfix chain loop: ->prop, ?->prop, ::prop/method, [idx], (args)
    loop {
        let mut p = cur;
        while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
            p += 1;
        }
        if p >= n || !mask[p] {
            break;
        }

        if bytes[p..].starts_with(b"?->") {
            p += 3;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }
            if p < n && (bytes[p].is_ascii_alphabetic() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                p += 1;
                while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                    p += 1;
                }
                cur = p;
                continue;
            } else {
                break;
            }
        } else if bytes[p..].starts_with(b"->") {
            p += 2;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }
            if p < n && (bytes[p].is_ascii_alphabetic() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                p += 1;
                while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                    p += 1;
                }
                cur = p;
                continue;
            } else {
                break;
            }
        } else if bytes[p..].starts_with(b"::") {
            p += 2;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }
            if p < n && bytes[p] == b'$' {
                p += 1;
            }
            if p < n && (bytes[p].is_ascii_alphabetic() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                p += 1;
                while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] >= 0x80) {
                    p += 1;
                }
                cur = p;
                continue;
            } else {
                break;
            }
        } else if bytes[p] == b'[' {
            // Array subscript [ ... ]
            let mut depth = 0;
            let mut close_idx = None;
            let mut s = p;
            while s < n {
                if mask[s] {
                    if bytes[s] == b'[' {
                        depth += 1;
                    } else if bytes[s] == b']' {
                        depth -= 1;
                        if depth == 0 {
                            close_idx = Some(s + 1);
                            break;
                        }
                    }
                }
                s += 1;
            }
            if let Some(ci) = close_idx {
                cur = ci;
                continue;
            } else {
                break;
            }
        } else if bytes[p] == b'(' {
            // Function or method call args ( ... )
            let mut depth = 0;
            let mut close_idx = None;
            let mut s = p;
            while s < n {
                if mask[s] {
                    if bytes[s] == b'(' {
                        depth += 1;
                    } else if bytes[s] == b')' {
                        depth -= 1;
                        if depth == 0 {
                            close_idx = Some(s + 1);
                            break;
                        }
                    }
                }
                s += 1;
            }
            if let Some(ci) = close_idx {
                cur = ci;
                continue;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    Some(cur)
}

// =========================================================================
// Step 2: Replace Legacy list(...) Destructuring with [...] Array Destructuring
// =========================================================================

/// Replaces legacy PHP `list(...)` destructuring syntax with modern bracket `[...]` destructuring.
///
/// Handles:
/// - Basic destructuring: `list($a, $b) = $coords;` -> `[$a, $b] = $coords;`
/// - Element skipping: `list($r, , $b) = getColors();` -> `[$r, , $b] = getColors();`
/// - Keyed destructuring: `list('id' => $id, 'role' => $role) = $user;` -> `['id' => $id, 'role' => $role] = $user;`
/// - Nested destructuring: `list($a, list($b, $c)) = $nested;` -> `[$a, [$b, $c]] = $nested;`
/// - Inside foreach: `foreach ($rows as list($a, $b))` -> `foreach ($rows as [$a, $b])`
///
/// Preserves:
/// - Method calls: `$obj->list(...)`, `$obj?->list(...)`
/// - Static calls: `Arr::list(...)`
/// - Variable functions: `$list(...)`
/// - Function declarations: `function list(...)`
/// - Occurrences inside strings and comments
pub fn replace_list_destructuring(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        // Must be at a word boundary
        if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'$' || bytes[i - 1] >= 0x80) {
            i += 1;
            continue;
        }

        // Match "list" case-insensitively
        if i + 4 <= n && bytes[i..i + 4].eq_ignore_ascii_case(b"list") {
            let after_word = i + 4;
            if after_word < n && (bytes[after_word].is_ascii_alphanumeric() || bytes[after_word] == b'_' || bytes[after_word] >= 0x80) {
                i = after_word;
                continue;
            }

            // Check what precedes 'list' (skipping whitespace)
            let mut b_idx = i;
            while b_idx > 0 && (bytes[b_idx - 1] == b' ' || bytes[b_idx - 1] == b'\t' || bytes[b_idx - 1] == b'\r' || bytes[b_idx - 1] == b'\n') {
                b_idx -= 1;
            }

            // Check method calls, static calls, nullsafe calls, variable calls, namespace references
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"::" {
                i = after_word;
                continue;
            }
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"->" {
                i = after_word;
                continue;
            }
            if b_idx >= 3 && &bytes[b_idx - 3..b_idx] == b"?->" {
                i = after_word;
                continue;
            }
            if b_idx >= 1 && (bytes[b_idx - 1] == b'$' || bytes[b_idx - 1] == b'\\') {
                i = after_word;
                continue;
            }

            // Check if preceded by 'function' (e.g. function list() or function &list())
            let before_trimmed = source[..b_idx].trim_end();
            if before_trimmed.ends_with("function") {
                let prefix_len = before_trimmed.len() - "function".len();
                if prefix_len == 0 || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric() && source.as_bytes()[prefix_len - 1] != b'_') {
                    i = after_word;
                    continue;
                }
            }
            if before_trimmed.ends_with('&') {
                let before_amp = before_trimmed[..before_trimmed.len() - 1].trim_end();
                if before_amp.ends_with("function") {
                    let prefix_len = before_amp.len() - "function".len();
                    if prefix_len == 0 || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric() && source.as_bytes()[prefix_len - 1] != b'_') {
                        i = after_word;
                        continue;
                    }
                }
            }

            // Skip whitespace up to '('
            let mut p = after_word;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'(' && mask[p] {
                let open_paren = p;

                // Find matching ')'
                let mut depth = 0;
                let mut close_paren = None;
                let mut cur = open_paren;
                while cur < n {
                    if mask[cur] {
                        if bytes[cur] == b'(' {
                            depth += 1;
                        } else if bytes[cur] == b')' {
                            depth -= 1;
                            if depth == 0 {
                                close_paren = Some(cur);
                                break;
                            }
                        }
                    }
                    cur += 1;
                }

                if let Some(cp) = close_paren {
                    edits.push(TextEdit {
                        start: i,
                        end: open_paren + 1,
                        replacement: "[".to_string(),
                    });
                    edits.push(TextEdit {
                        start: cp,
                        end: cp + 1,
                        replacement: "]".to_string(),
                    });
                    count += 1;
                    i = after_word;
                    continue;
                }
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

/// Rewrites `foreach ($items as $value)` and `foreach ($items as $key => $value)`
/// to `for ($value in $items)` and `for ($key => $value in $items)`.
pub fn replace_foreach_with_for_in(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }
        if i > 0 && (is_migrate_word_byte(bytes[i - 1]) || bytes[i - 1] == b'@') {
            i += 1;
            continue;
        }
        if i + 7 <= n && &bytes[i..i + 7] == b"foreach" {
            let after_word = i + 7;
            if after_word < n && is_migrate_word_byte(bytes[after_word]) {
                i = after_word;
                continue;
            }
            let mut p = after_word;
            while p < n && matches!(bytes[p], b' ' | b'\t' | b'\r' | b'\n') {
                p += 1;
            }
            if p >= n || bytes[p] != b'(' || !mask[p] {
                i = after_word;
                continue;
            }
            let open = p;
            let mut depth = 0i32;
            let mut as_at = None;
            let mut close = None;
            let mut cur = open;
            while cur < n {
                if mask[cur] {
                    if bytes[cur] == b'(' {
                        depth += 1;
                    } else if bytes[cur] == b')' {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(cur);
                            break;
                        }
                    } else if depth == 1 && as_at.is_none() && cur + 2 <= n && &bytes[cur..cur + 2] == b"as" {
                        let before_ok = cur == 0 || !is_migrate_word_byte(bytes[cur - 1]);
                        let after_as = cur + 2;
                        let after_ok = after_as >= n || !is_migrate_word_byte(bytes[after_as]);
                        if before_ok && after_ok {
                            as_at = Some(cur);
                        }
                    }
                }
                cur += 1;
            }
            if let (Some(as_pos), Some(cp)) = (as_at, close) {
                let iterable = source[open + 1..as_pos].trim();
                let binding = source[as_pos + 2..cp].trim();
                if !iterable.is_empty() && !binding.is_empty() {
                    edits.push(TextEdit {
                        start: i,
                        end: cp + 1,
                        replacement: format!("for ({} in {})", binding, iterable),
                    });
                    count += 1;
                    i = cp + 1;
                    continue;
                }
            }
            i = after_word;
            continue;
        }
        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }
    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }
    (result, count)
}

fn is_migrate_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

// =========================================================================
// Step 3: Remove Error Suppression '@' Operator (@unlink(...) -> unlink(...))
// =========================================================================

/// Removes legacy PHP error suppression operator `@`:
/// - `@unlink($file);` -> `unlink($file);`
/// - `@file_get_contents($url)` -> `file_get_contents($url)`
/// - `@$arr['key']` -> `$arr['key']`
/// - `@mkdir($dir, 0777, true)` -> `mkdir($dir, 0777, true)`
/// - `@@foo()` -> `foo()`
/// - `return @json_decode($str);` -> `return json_decode($str);`
/// - `if (@($a / $b))` -> `if (($a / $b))`
///
/// Preserves:
/// - Email addresses inside strings and HTML (`admin@example.com`)
/// - PHPDoc / annotations in comments (`@param`, `@return`, `@var`, `@deprecated`)
/// - Template directives (`@if`, `@foreach`, `@extends`, `@section`, etc.)
pub fn remove_error_suppression(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    let has_php_tags = source.contains("<?php")
        || source.contains("<?=")
        || source.contains("<? ")
        || source.contains("<?\n")
        || source.contains("<?\r");

    // Track whether we are inside <?php ... ?> tags
    let mut in_php = !has_php_tags;

    while i < n {
        // Track PHP tag boundaries if file uses <?php tags
        if has_php_tags {
            if !in_php {
                if bytes[i..].starts_with(b"<?php") {
                    in_php = true;
                    i += 5;
                    continue;
                } else if bytes[i..].starts_with(b"<?=") {
                    in_php = true;
                    i += 3;
                    continue;
                } else if bytes[i..].starts_with(b"<?") && (i + 2 == n || bytes[i + 2] == b' ' || bytes[i + 2] == b'\t' || bytes[i + 2] == b'\r' || bytes[i + 2] == b'\n') {
                    in_php = true;
                    i += 2;
                    continue;
                }
            } else if mask[i] && bytes[i..].starts_with(b"?>") {
                in_php = false;
                i += 2;
                continue;
            }
        }

        if !in_php || !mask[i] || bytes[i] != b'@' {
            i += 1;
            continue;
        }

        // Never strip '@' that is part of Rade template delimiters (<@, <@!, <@?, <@--, <@@, @>)
        if (i > 0 && bytes[i - 1] == b'<') || (i + 1 < n && bytes[i + 1] == b'>') {
            i += 1;
            continue;
        }

        // Check preceding character (skipping whitespace backwards)
        let mut b_idx = i;
        while b_idx > 0 && (bytes[b_idx - 1] == b' ' || bytes[b_idx - 1] == b'\t' || bytes[b_idx - 1] == b'\r' || bytes[b_idx - 1] == b'\n') {
            b_idx -= 1;
        }

        let before_ws = &source[..b_idx];
        if before_ws.ends_with("<?php") || before_ws.ends_with("<?=") || before_ws.ends_with("<?") {
            // Preceded by PHP opening tag -> valid position for expression / statement
        } else if b_idx > 0 {
            let prev_byte = bytes[b_idx - 1];

            // If preceded by a closing delimiter, literal quote, or backslash, it's NOT error suppression
            if prev_byte == b')' || prev_byte == b']' || prev_byte == b'}' || prev_byte == b'\'' || prev_byte == b'"' || prev_byte == b'`' || prev_byte == b'\\' {
                i += 1;
                continue;
            }

            // If preceded by an alphanumeric char or '_' or '$' or unicode:
            if prev_byte.is_ascii_alphanumeric() || prev_byte == b'_' || prev_byte == b'$' || prev_byte >= 0x80 {
                // Check if the preceding word is a PHP keyword that can precede an expression
                let mut word_start = b_idx - 1;
                while word_start > 0 && (bytes[word_start - 1].is_ascii_alphanumeric() || bytes[word_start - 1] == b'_') {
                    word_start -= 1;
                }
                let prev_word = &source[word_start..b_idx];

                let is_preceding_keyword = matches!(
                    prev_word.to_ascii_lowercase().as_str(),
                    "return" | "yield" | "echo" | "print" | "case" | "throw" | "and" | "or" | "xor" | "clone" | "new" | "instanceof" | "match"
                );

                if !is_preceding_keyword {
                    // Preceded by an identifier / variable / number like `admin@` or `$x@` -> NOT error suppression
                    i += 1;
                    continue;
                }
            }
        }

        // Check following character (skipping whitespace forwards)
        let mut p = i + 1;
        while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
            p += 1;
        }

        if p >= n {
            i += 1;
            continue;
        }

        let next_byte = bytes[p];

        // In PHP, the silenced operand must be a valid expression:
        // - variable: $foo
        // - parenthesized expression: (...)
        // - array: [...]
        // - namespace separator: \foo()
        // - unary operator: !, ~, +, -, @
        // - identifier / function call: unlink(...)
        let is_valid_operand = match next_byte {
            b'$' | b'(' | b'[' | b'\\' | b'!' | b'~' | b'+' | b'-' | b'@' => true,
            b if b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 => {
                // Read identifier
                let id_start = p;
                let mut id_end = p;
                while id_end < n && (bytes[id_end].is_ascii_alphanumeric() || bytes[id_end] == b'_' || bytes[id_end] >= 0x80) {
                    id_end += 1;
                }
                let id = &source[id_start..id_end];

                // Ensure it's not a template/Blade directive
                !is_blade_directive(id)
            }
            _ => false,
        };

        if !is_valid_operand {
            i += 1;
            continue;
        }

        // Found error suppression operator '@'.
        // Consume '@' and any following horizontal spaces/tabs between '@' and the operand.
        let mut edit_end = i + 1;
        while edit_end < n && (bytes[edit_end] == b' ' || bytes[edit_end] == b'\t') {
            edit_end += 1;
        }

        edits.push(TextEdit {
            start: i,
            end: edit_end,
            replacement: String::new(),
        });
        count += 1;
        i = edit_end;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

fn is_blade_directive(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "if" | "elseif" | "else" | "endif"
            | "unless" | "endunless"
            | "isset" | "endisset"
            | "empty" | "endempty"
            | "auth" | "endauth"
            | "guest" | "endguest"
            | "production" | "endproduction"
            | "env" | "endenv"
            | "hassection" | "sectionmissing"
            | "switch" | "case" | "default" | "endswitch" | "break" | "continue"
            | "for" | "endfor"
            | "foreach" | "endforeach"
            | "forelse" | "endforelse"
            | "while" | "endwhile"
            | "extends" | "section" | "endsection" | "yield" | "show"
            | "include" | "includeif" | "includewhen" | "includeunless" | "includefirst"
            | "each" | "once" | "endonce"
            | "push" | "endpush" | "stack" | "prepend" | "endprepend"
            | "inject" | "component" | "endcomponent" | "slot" | "endslot"
            | "props" | "aware"
            | "vite" | "livewire" | "csrf" | "method" | "dd" | "dump"
            | "rhp" | "endrhp" | "php" | "endphp"
    )
}

// =========================================================================
// Step 6: Replace $_GET[...] Array Access with Request::query(...)
// =========================================================================

/// Replaces legacy PHP `$_GET[...]` query parameter accesses with modern `Request::query(...)`:
/// - `$_GET['id']` -> `Request::query('id')`
/// - `$_GET["id"]` -> `Request::query("id")`
/// - `$_GET[$key]` -> `Request::query($key)`
/// - `$_GET[0]` -> `Request::query(0)`
/// - `$_GET['filter']['sub']` -> `Request::query('filter')['sub']`
///
/// Preserves:
/// - Plain `$_GET` variable references (e.g. `$params = $_GET;`, `foreach ($_GET as $k => $v)`)
/// - Occurrences inside string literals or comments
pub fn replace_get_array_access(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    let has_php_tags = source.contains("<?php")
        || source.contains("<?=")
        || source.contains("<? ")
        || source.contains("<?\n")
        || source.contains("<?\r");

    let mut in_php = !has_php_tags;

    while i < n {
        if has_php_tags {
            if !in_php {
                if bytes[i..].starts_with(b"<?php") {
                    in_php = true;
                    i += 5;
                    continue;
                } else if bytes[i..].starts_with(b"<?=") {
                    in_php = true;
                    i += 3;
                    continue;
                } else if bytes[i..].starts_with(b"<?") && (i + 2 == n || bytes[i + 2] == b' ' || bytes[i + 2] == b'\t' || bytes[i + 2] == b'\r' || bytes[i + 2] == b'\n') {
                    in_php = true;
                    i += 2;
                    continue;
                }
            } else if mask[i] && bytes[i..].starts_with(b"?>") {
                in_php = false;
                i += 2;
                continue;
            }
        }

        if !in_php || !mask[i] {
            i += 1;
            continue;
        }

        // Word boundary check before start
        if i > 0 {
            let prev = bytes[i - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$' || prev >= 0x80 {
                i += 1;
                continue;
            }
        }

        // Check for "$_GET" (5 bytes)
        let word = "$_GET";
        if i + word.len() <= n && bytes[i..i + word.len()].eq_ignore_ascii_case(word.as_bytes()) {
            let after_word = i + word.len();

            // Word boundary check after $_GET
            if after_word < n && (bytes[after_word].is_ascii_alphanumeric() || bytes[after_word] == b'_' || bytes[after_word] >= 0x80) {
                i = after_word;
                continue;
            }

            // Skip whitespace up to '['
            let mut p = after_word;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'[' && mask[p] {
                // Find matching ']'
                let mut depth = 0;
                let mut close_bracket = None;
                let mut cur = p;
                while cur < n {
                    if mask[cur] {
                        if bytes[cur] == b'[' {
                            depth += 1;
                        } else if bytes[cur] == b']' {
                            depth -= 1;
                            if depth == 0 {
                                close_bracket = Some(cur);
                                break;
                            }
                        }
                    }
                    cur += 1;
                }

                if let Some(cb) = close_bracket {
                    let inner = &source[p + 1..cb];
                    let trimmed = inner.trim();
                    if !trimmed.is_empty() {
                        edits.push(TextEdit {
                            start: i,
                            end: cb + 1,
                            replacement: format!("Request::query({})", trimmed),
                        });
                        count += 1;
                        i = cb + 1;
                        continue;
                    }
                }
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

// =========================================================================
// Step 7: Replace $_POST[...] array access with Request::body(...)
// =========================================================================

/// Replaces legacy `$_POST[...]` body array accesses with `Request::body(...)`.
///
/// Converts:
/// - `$_POST['id']` -> `Request::body('id')`
/// - `$_POST["id"]` -> `Request::body("id")`
/// - `$_POST[$key]` -> `Request::body($key)`
/// - `$_POST[0]` -> `Request::body(0)`
/// - `$_POST['filter']['sub']` -> `Request::body('filter')['sub']`
///
/// Preserves:
/// - Plain `$_POST` variable references (e.g. `$params = $_POST;`, `foreach ($_POST as $k => $v)`)
/// - Occurrences inside string literals or comments
pub fn replace_post_array_access(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    let has_php_tags = source.contains("<?php")
        || source.contains("<?=")
        || source.contains("<? ")
        || source.contains("<?\n")
        || source.contains("<?\r");

    let mut in_php = !has_php_tags;

    while i < n {
        if has_php_tags {
            if !in_php {
                if bytes[i..].starts_with(b"<?php") {
                    in_php = true;
                    i += 5;
                    continue;
                } else if bytes[i..].starts_with(b"<?=") {
                    in_php = true;
                    i += 3;
                    continue;
                } else if bytes[i..].starts_with(b"<?") && (i + 2 == n || bytes[i + 2] == b' ' || bytes[i + 2] == b'\t' || bytes[i + 2] == b'\r' || bytes[i + 2] == b'\n') {
                    in_php = true;
                    i += 2;
                    continue;
                }
            } else if mask[i] && bytes[i..].starts_with(b"?>") {
                in_php = false;
                i += 2;
                continue;
            }
        }

        if !in_php || !mask[i] {
            i += 1;
            continue;
        }

        // Word boundary check before start
        if i > 0 {
            let prev = bytes[i - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$' || prev >= 0x80 {
                i += 1;
                continue;
            }
        }

        // Check for "$_POST" (6 bytes)
        let word = "$_POST";
        if i + word.len() <= n && bytes[i..i + word.len()].eq_ignore_ascii_case(word.as_bytes()) {
            let after_word = i + word.len();

            // Word boundary check after $_POST
            if after_word < n && (bytes[after_word].is_ascii_alphanumeric() || bytes[after_word] == b'_' || bytes[after_word] >= 0x80) {
                i = after_word;
                continue;
            }

            // Skip whitespace up to '['
            let mut p = after_word;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'[' && mask[p] {
                // Find matching ']'
                let mut depth = 0;
                let mut close_bracket = None;
                let mut cur = p;
                while cur < n {
                    if mask[cur] {
                        if bytes[cur] == b'[' {
                            depth += 1;
                        } else if bytes[cur] == b']' {
                            depth -= 1;
                            if depth == 0 {
                                close_bracket = Some(cur);
                                break;
                            }
                        }
                    }
                    cur += 1;
                }

                if let Some(cb) = close_bracket {
                    let inner = &source[p + 1..cb];
                    let trimmed = inner.trim();
                    if !trimmed.is_empty() {
                        edits.push(TextEdit {
                            start: i,
                            end: cb + 1,
                            replacement: format!("Request::body({})", trimmed),
                        });
                        count += 1;
                        i = cb + 1;
                        continue;
                    }
                }
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

// =========================================================================
// Step 8: Replace var_dump(...) and var_export(...) with dd(...)
// =========================================================================

/// Replaces legacy PHP debugging calls `var_dump(...)` and `var_export(...)` with `dd(...)`.
///
/// Converts:
/// - `var_dump($a);` -> `dd($a);`
/// - `var_dump($a, $b);` -> `dd($a, $b);`
/// - `var_export($x);` -> `dd($x);`
/// - `\var_dump($x);` -> `dd($x);`
/// - `\var_export($x);` -> `dd($x);`
///
/// Preserves:
/// - Method calls: `$obj->var_dump(...)`, `$obj?->var_export(...)`
/// - Static calls: `Dumper::var_dump(...)`, `Exporter::var_export(...)`
/// - Function declarations: `function var_dump(...)`
/// - Variable functions: `$var_dump(...)`
/// - Occurrences inside strings and comments
pub fn replace_var_dump_and_export(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    let has_php_tags = source.contains("<?php")
        || source.contains("<?=")
        || source.contains("<? ")
        || source.contains("<?\n")
        || source.contains("<?\r");

    let mut in_php = !has_php_tags;

    while i < n {
        if has_php_tags {
            if !in_php {
                if bytes[i..].starts_with(b"<?php") {
                    in_php = true;
                    i += 5;
                    continue;
                } else if bytes[i..].starts_with(b"<?=") {
                    in_php = true;
                    i += 3;
                    continue;
                } else if bytes[i..].starts_with(b"<?") && (i + 2 == n || bytes[i + 2] == b' ' || bytes[i + 2] == b'\t' || bytes[i + 2] == b'\r' || bytes[i + 2] == b'\n') {
                    in_php = true;
                    i += 2;
                    continue;
                }
            } else if mask[i] && bytes[i..].starts_with(b"?>") {
                in_php = false;
                i += 2;
                continue;
            }
        }

        if !in_php || !mask[i] {
            i += 1;
            continue;
        }

        // Check for optional leading backslash: \var_dump or \var_export
        let has_leading_backslash = bytes[i] == b'\\';
        let word_start = if has_leading_backslash { i + 1 } else { i };

        // Must be at a word boundary before
        if i > 0 {
            let prev = bytes[i - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$' || prev >= 0x80 {
                i += 1;
                continue;
            }
        }

        // Check if word is "var_dump" (8 bytes) or "var_export" (10 bytes)
        let matched_len = if word_start + 8 <= n && bytes[word_start..word_start + 8].eq_ignore_ascii_case(b"var_dump") {
            Some(8)
        } else if word_start + 10 <= n && bytes[word_start..word_start + 10].eq_ignore_ascii_case(b"var_export") {
            Some(10)
        } else {
            None
        };

        if let Some(wlen) = matched_len {
            let after_word = word_start + wlen;

            // Must be at a word boundary after
            if after_word < n && (bytes[after_word].is_ascii_alphanumeric() || bytes[after_word] == b'_' || bytes[after_word] >= 0x80) {
                i = after_word;
                continue;
            }

            // Check what precedes (skipping whitespace backwards before i)
            let mut b_idx = i;
            while b_idx > 0 && (bytes[b_idx - 1] == b' ' || bytes[b_idx - 1] == b'\t' || bytes[b_idx - 1] == b'\r' || bytes[b_idx - 1] == b'\n') {
                b_idx -= 1;
            }

            // Reject method calls, static calls, nullsafe calls, variable calls
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"::" {
                i = after_word;
                continue;
            }
            if b_idx >= 2 && &bytes[b_idx - 2..b_idx] == b"->" {
                i = after_word;
                continue;
            }
            if b_idx >= 3 && &bytes[b_idx - 3..b_idx] == b"?->" {
                i = after_word;
                continue;
            }
            if b_idx >= 1 && bytes[b_idx - 1] == b'$' {
                i = after_word;
                continue;
            }

            // Reject function definition: function var_dump(...) or function &var_dump(...)
            let before_trimmed = source[..b_idx].trim_end();
            if before_trimmed.ends_with("function") {
                let prefix_len = before_trimmed.len() - "function".len();
                if prefix_len == 0 || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric() && source.as_bytes()[prefix_len - 1] != b'_') {
                    i = after_word;
                    continue;
                }
            }
            if before_trimmed.ends_with('&') {
                let before_amp = before_trimmed[..before_trimmed.len() - 1].trim_end();
                if before_amp.ends_with("function") {
                    let prefix_len = before_amp.len() - "function".len();
                    if prefix_len == 0 || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric() && source.as_bytes()[prefix_len - 1] != b'_') {
                        i = after_word;
                        continue;
                    }
                }
            }

            // Must be followed by '(' (skipping whitespace forwards)
            let mut p = after_word;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'(' && mask[p] {
                edits.push(TextEdit {
                    start: i,
                    end: after_word,
                    replacement: "dd".to_string(),
                });
                count += 1;
                i = after_word;
                continue;
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

// =========================================================================
// Step 5: Detect non-UTF-8 strings and update function parameters to 'byte'
// =========================================================================

/// Detects non-UTF-8 strings in PHP source code (literals with \x80..\xFF or raw bytes),
/// determines if they or variables holding them are passed as arguments to functions or methods,
/// and updates those parameter type hints to `byte`.
pub fn upgrade_binary_string_arguments(source: &str) -> (String, usize) {
    let program = match crate::parser::parse(source) {
        Ok(p) => p,
        Err(_) => return (source.to_string(), 0),
    };

    // 1. Identify which variables hold non-UTF-8 strings
    let mut binary_vars: std::collections::HashSet<String> = std::collections::HashSet::new();
    find_binary_assignments(&program.statements, &mut binary_vars);

    // 2. Map (fn_name, arg_index) -> bool (is_binary)
    let mut binary_args: std::collections::HashSet<(String, usize)> = std::collections::HashSet::new();
    find_binary_calls(&program.statements, &binary_vars, &mut binary_args);

    // 3. Locate matching function and method definitions and collect edits
    let mut edits: Vec<TextEdit> = Vec::new();
    collect_param_type_edits(&program.statements, &binary_args, &binary_vars, &mut edits, source);

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    let count = edits.len();
    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    edits.dedup_by(|a, b| a.start == b.start && a.end == b.end);

    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

fn is_expr_binary(expr: &crate::ast::expr::Expr<'_>, binary_vars: &std::collections::HashSet<String>) -> bool {
    use crate::ast::expr::{ExprKind, Literal};
    match &expr.kind {
        ExprKind::Literal(Literal::String { raw, .. }) => {
            crate::lexer::token::find_invalid_utf8_escape(raw).is_some()
        }
        ExprKind::Literal(Literal::Bytes { .. }) => true,
        ExprKind::Cast { kind: crate::ast::types::CastType::Bytes, .. } => true,
        ExprKind::Variable(var) => binary_vars.contains(var.name),
        ExprKind::Call { callee, .. } => {
            if let ExprKind::Ident(id) = &callee.kind {
                matches!(id.name, "byte" | "Byte" | "bytes" | "Bytes")
            } else {
                false
            }
        }
        ExprKind::MethodCall { method, .. } => {
            matches!(method.name, "toEncoding" | "slice" | "convert")
        }
        ExprKind::StaticCall { target, method, .. } => {
            if let ExprKind::Ident(target_id) = &target.kind {
                if target_id.name == "Str" {
                    matches!(method.name, "bytes" | "toEncoding" | "convertEncoding" | "fromBytes")
                } else {
                    false
                }
            } else {
                false
            }
        }
        ExprKind::Grouping(inner) => is_expr_binary(inner, binary_vars),
        _ => false,
    }
}

fn find_binary_assignments(stmts: &[crate::ast::stmt::Stmt<'_>], binary_vars: &mut std::collections::HashSet<String>) {
    use crate::ast::expr::ExprKind;
    use crate::ast::stmt::StmtKind;

    for stmt in stmts {
        match &stmt.kind {
            StmtKind::VarDecl { var, init: Some(init), .. } => {
                if is_expr_binary(init, binary_vars) {
                    binary_vars.insert(var.name.to_string());
                }
            }
            StmtKind::Expr(expr) => {
                if let ExprKind::Assign { target, value, .. } = &expr.kind {
                    if let ExprKind::Variable(var) = &target.kind {
                        if is_expr_binary(value, binary_vars) {
                            binary_vars.insert(var.name.to_string());
                        }
                    }
                }
            }
            StmtKind::Block(inner) | StmtKind::Namespace { body: Some(inner), .. } => {
                find_binary_assignments(inner, binary_vars);
            }
            StmtKind::If { then_branch, elseif_branches, else_branch, .. } => {
                find_binary_assignments(std::slice::from_ref(then_branch.as_ref()), binary_vars);
                for elif in elseif_branches {
                    find_binary_assignments(std::slice::from_ref(&elif.body), binary_vars);
                }
                if let Some(eb) = else_branch {
                    find_binary_assignments(std::slice::from_ref(eb.as_ref()), binary_vars);
                }
            }
            StmtKind::While { body, .. }
            | StmtKind::DoWhile { body, .. }
            | StmtKind::For { body, .. }
            | StmtKind::Foreach { body, .. }
            | StmtKind::ForIn { body, .. }
            | StmtKind::Loop { body } => {
                find_binary_assignments(std::slice::from_ref(body.as_ref()), binary_vars);
            }
            StmtKind::FunctionDecl(f) => {
                if let Some(ref body) = f.body {
                    find_binary_assignments(body, binary_vars);
                }
            }
            StmtKind::ClassDecl(c) => {
                for member in &c.members {
                    if let crate::ast::stmt::ClassMemberKind::Method(m) = &member.kind {
                        if let Some(ref body) = m.function.body {
                            find_binary_assignments(body, binary_vars);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn find_binary_calls(
    stmts: &[crate::ast::stmt::Stmt<'_>],
    binary_vars: &std::collections::HashSet<String>,
    binary_args: &mut std::collections::HashSet<(String, usize)>,
) {
    use crate::ast::stmt::StmtKind;
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Expr(expr) => {
                inspect_expr_for_calls(expr, binary_vars, binary_args);
            }
            StmtKind::VarDecl { init: Some(init), .. } => {
                inspect_expr_for_calls(init, binary_vars, binary_args);
            }
            StmtKind::Return(Some(expr)) => {
                inspect_expr_for_calls(expr, binary_vars, binary_args);
            }
            StmtKind::Echo(exprs) => {
                for e in exprs {
                    inspect_expr_for_calls(e, binary_vars, binary_args);
                }
            }
            StmtKind::Block(inner) | StmtKind::Namespace { body: Some(inner), .. } => {
                find_binary_calls(inner, binary_vars, binary_args);
            }
            StmtKind::If { condition, then_branch, elseif_branches, else_branch } => {
                inspect_expr_for_calls(condition, binary_vars, binary_args);
                find_binary_calls(std::slice::from_ref(then_branch.as_ref()), binary_vars, binary_args);
                for elif in elseif_branches {
                    inspect_expr_for_calls(&elif.condition, binary_vars, binary_args);
                    find_binary_calls(std::slice::from_ref(&elif.body), binary_vars, binary_args);
                }
                if let Some(eb) = else_branch {
                    find_binary_calls(std::slice::from_ref(eb.as_ref()), binary_vars, binary_args);
                }
            }
            StmtKind::While { condition, body } | StmtKind::DoWhile { condition, body } => {
                inspect_expr_for_calls(condition, binary_vars, binary_args);
                find_binary_calls(std::slice::from_ref(body.as_ref()), binary_vars, binary_args);
            }
            StmtKind::For { init, condition, update, body } => {
                for e in init {
                    inspect_expr_for_calls(e, binary_vars, binary_args);
                }
                for e in condition {
                    inspect_expr_for_calls(e, binary_vars, binary_args);
                }
                for e in update {
                    inspect_expr_for_calls(e, binary_vars, binary_args);
                }
                find_binary_calls(std::slice::from_ref(body.as_ref()), binary_vars, binary_args);
            }
            StmtKind::Foreach { expr, body, .. } => {
                inspect_expr_for_calls(expr, binary_vars, binary_args);
                find_binary_calls(std::slice::from_ref(body.as_ref()), binary_vars, binary_args);
            }
            StmtKind::FunctionDecl(f) => {
                if let Some(ref body) = f.body {
                    find_binary_calls(body, binary_vars, binary_args);
                }
            }
            StmtKind::ClassDecl(c) => {
                for member in &c.members {
                    if let crate::ast::stmt::ClassMemberKind::Method(m) = &member.kind {
                        if let Some(ref body) = m.function.body {
                            find_binary_calls(body, binary_vars, binary_args);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn inspect_expr_for_calls(
    expr: &crate::ast::expr::Expr<'_>,
    binary_vars: &std::collections::HashSet<String>,
    binary_args: &mut std::collections::HashSet<(String, usize)>,
) {
    use crate::ast::expr::ExprKind;
    match &expr.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(id) = &callee.kind {
                for (idx, arg) in args.iter().enumerate() {
                    if is_expr_binary(&arg.value, binary_vars) {
                        binary_args.insert((id.name.to_string(), idx));
                    }
                }
            }
            inspect_expr_for_calls(callee, binary_vars, binary_args);
            for arg in args {
                inspect_expr_for_calls(&arg.value, binary_vars, binary_args);
            }
        }
        ExprKind::MethodCall { object, method, args, .. } => {
            for (idx, arg) in args.iter().enumerate() {
                if is_expr_binary(&arg.value, binary_vars) {
                    binary_args.insert((method.name.to_string(), idx));
                }
            }
            inspect_expr_for_calls(object, binary_vars, binary_args);
            for arg in args {
                inspect_expr_for_calls(&arg.value, binary_vars, binary_args);
            }
        }
        ExprKind::StaticCall { method, args, .. } => {
            for (idx, arg) in args.iter().enumerate() {
                if is_expr_binary(&arg.value, binary_vars) {
                    binary_args.insert((method.name.to_string(), idx));
                }
            }
            for arg in args {
                inspect_expr_for_calls(&arg.value, binary_vars, binary_args);
            }
        }
        ExprKind::Assign { target, value, .. } => {
            inspect_expr_for_calls(target, binary_vars, binary_args);
            inspect_expr_for_calls(value, binary_vars, binary_args);
        }
        ExprKind::Binary { left, right, .. } => {
            inspect_expr_for_calls(left, binary_vars, binary_args);
            inspect_expr_for_calls(right, binary_vars, binary_args);
        }
        ExprKind::Unary { expr, .. } | ExprKind::Grouping(expr) => {
            inspect_expr_for_calls(expr, binary_vars, binary_args);
        }
        ExprKind::Ternary { condition, if_true, if_false } => {
            inspect_expr_for_calls(condition, binary_vars, binary_args);
            if let Some(t) = if_true {
                inspect_expr_for_calls(t, binary_vars, binary_args);
            }
            inspect_expr_for_calls(if_false, binary_vars, binary_args);
        }
        ExprKind::Array(elements) => {
            for el in elements {
                if let Some(k) = &el.key {
                    inspect_expr_for_calls(k, binary_vars, binary_args);
                }
                inspect_expr_for_calls(&el.value, binary_vars, binary_args);
            }
        }
        _ => {}
    }
}

fn collect_param_type_edits(
    stmts: &[crate::ast::stmt::Stmt<'_>],
    binary_args: &std::collections::HashSet<(String, usize)>,
    binary_vars: &std::collections::HashSet<String>,
    edits: &mut Vec<TextEdit>,
    source: &str,
) {
    use crate::ast::stmt::StmtKind;

    for stmt in stmts {
        match &stmt.kind {
            StmtKind::FunctionDecl(func) => {
                check_fn_params(func.name.name, &func.params, binary_args, binary_vars, edits, source);
                if let Some(ref body) = func.body {
                    collect_param_type_edits(body, binary_args, binary_vars, edits, source);
                }
            }
            StmtKind::ClassDecl(class_decl) => {
                for member in &class_decl.members {
                    if let crate::ast::stmt::ClassMemberKind::Method(method) = &member.kind {
                        check_fn_params(method.function.name.name, &method.function.params, binary_args, binary_vars, edits, source);
                        if let Some(ref body) = method.function.body {
                            collect_param_type_edits(body, binary_args, binary_vars, edits, source);
                        }
                    }
                }
            }
            StmtKind::Block(inner) | StmtKind::Namespace { body: Some(inner), .. } => {
                collect_param_type_edits(inner, binary_args, binary_vars, edits, source);
            }
            StmtKind::If { then_branch, elseif_branches, else_branch, .. } => {
                collect_param_type_edits(std::slice::from_ref(then_branch.as_ref()), binary_args, binary_vars, edits, source);
                for elif in elseif_branches {
                    collect_param_type_edits(std::slice::from_ref(&elif.body), binary_args, binary_vars, edits, source);
                }
                if let Some(eb) = else_branch {
                    collect_param_type_edits(std::slice::from_ref(eb.as_ref()), binary_args, binary_vars, edits, source);
                }
            }
            StmtKind::While { body, .. }
            | StmtKind::DoWhile { body, .. }
            | StmtKind::For { body, .. }
            | StmtKind::Foreach { body, .. }
            | StmtKind::ForIn { body, .. }
            | StmtKind::Loop { body } => {
                collect_param_type_edits(std::slice::from_ref(body.as_ref()), binary_args, binary_vars, edits, source);
            }
            StmtKind::Expr(expr) | StmtKind::VarDecl { init: Some(expr), .. } | StmtKind::Return(Some(expr)) => {
                inspect_expr_for_param_edits(expr, binary_args, binary_vars, edits, source);
            }
            _ => {}
        }
    }
}

fn inspect_expr_for_param_edits(
    expr: &crate::ast::expr::Expr<'_>,
    binary_args: &std::collections::HashSet<(String, usize)>,
    binary_vars: &std::collections::HashSet<String>,
    edits: &mut Vec<TextEdit>,
    source: &str,
) {
    use crate::ast::expr::ExprKind;
    match &expr.kind {
        ExprKind::Closure { params, body, .. } => {
            check_fn_params("", params, binary_args, binary_vars, edits, source);
            collect_param_type_edits(body, binary_args, binary_vars, edits, source);
        }
        ExprKind::ArrowFunction { params, body, .. } => {
            check_fn_params("", params, binary_args, binary_vars, edits, source);
            inspect_expr_for_param_edits(body, binary_args, binary_vars, edits, source);
        }
        ExprKind::Call { callee, args } => {
            inspect_expr_for_param_edits(callee, binary_args, binary_vars, edits, source);
            for arg in args {
                inspect_expr_for_param_edits(&arg.value, binary_args, binary_vars, edits, source);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            inspect_expr_for_param_edits(object, binary_args, binary_vars, edits, source);
            for arg in args {
                inspect_expr_for_param_edits(&arg.value, binary_args, binary_vars, edits, source);
            }
        }
        ExprKind::StaticCall { args, .. } => {
            for arg in args {
                inspect_expr_for_param_edits(&arg.value, binary_args, binary_vars, edits, source);
            }
        }
        ExprKind::Assign { target, value, .. } => {
            inspect_expr_for_param_edits(target, binary_args, binary_vars, edits, source);
            inspect_expr_for_param_edits(value, binary_args, binary_vars, edits, source);
        }
        ExprKind::Array(elems) => {
            for elem in elems {
                if let Some(ref k) = elem.key {
                    inspect_expr_for_param_edits(k, binary_args, binary_vars, edits, source);
                }
                inspect_expr_for_param_edits(&elem.value, binary_args, binary_vars, edits, source);
            }
        }
        ExprKind::Grouping(inner) => {
            inspect_expr_for_param_edits(inner, binary_args, binary_vars, edits, source);
        }
        _ => {}
    }
}

fn check_fn_params(
    fn_name: &str,
    params: &[crate::ast::stmt::Param<'_>],
    binary_args: &std::collections::HashSet<(String, usize)>,
    binary_vars: &std::collections::HashSet<String>,
    edits: &mut Vec<TextEdit>,
    source: &str,
) {
    for (idx, param) in params.iter().enumerate() {
        let is_binary_call_arg = !fn_name.is_empty() && binary_args.contains(&(fn_name.to_string(), idx));
        let is_binary_default = param.default_value.as_ref().map_or(false, |def| is_expr_binary(def, binary_vars));
        let is_binary_type_hint = param.type_hint.as_ref().map_or(false, |hint| {
            let raw = source[hint.span.start..hint.span.end].trim();
            raw == "binary" || raw == "bytes"
        });

        if is_binary_call_arg || is_binary_default || is_binary_type_hint {
            // Check if parameter is already typed or untyped
            if let Some(ref hint) = param.type_hint {
                // If it's already "byte" or "bytes", nothing to change
                let raw_hint = &source[hint.span.start..hint.span.end];
                if raw_hint.trim() != "byte" {
                    edits.push(TextEdit {
                        start: hint.span.start,
                        end: hint.span.end,
                        replacement: "byte".to_string(),
                    });
                }
            } else {
                // Untyped parameter: insert ": byte" after param name
                let insert_pos = param.name.span.end;
                edits.push(TextEdit {
                    start: insert_pos,
                    end: insert_pos,
                    replacement: ": byte".to_string(),
                });
            }
        }
    }
}

// =========================================================================
// Step 6: Rewrite PHP named arguments to `'name' => value`
// =========================================================================

/// Migrate named arguments across a PHP source string.
/// Converts call sites with named arguments (`fn(b: 2, a: 1)`) to
/// `'name' => value` (`fn('b' => 2, 'a' => 1)`), keeping the written order.
/// Rewrite prefix nullable types to postfix form.
///
/// `?int` becomes `int?`, `\App\User` prefixed with `?` becomes `\App\User?`,
/// and untyped `?$var` becomes `mixed? $var`. Strings, comments, `?->`, `??`,
/// `?:`, and ternary branches such as `$flag ? int($x) : 0` are left alone.
/// A `?` beside `|` or `&` is left alone so the result is not `int?|string`.
pub fn rewrite_postfix_nullable(source: &str) -> String {
    let tokens = match Lexer::tokenize(source) {
        Ok(tokens) => tokens,
        Err(_) => return source.to_string(),
    };
    if tokens.is_empty() {
        return source.to_string();
    }

    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        if !matches!(tokens[i].token, Token::Question) {
            i += 1;
            continue;
        }
        if let Some((end_idx, replacement)) = match_prefix_nullable(source, &tokens, i) {
            let q_start = tokens[i].span.start;
            let type_end = tokens[end_idx].span.end;
            out.push_str(&source[cursor..q_start]);
            out.push_str(&replacement);
            cursor = type_end;
            i = end_idx + 1;
        } else {
            i += 1;
        }
    }
    out.push_str(&source[cursor..]);
    out
}

fn match_prefix_nullable(
    source: &str,
    tokens: &[crate::lexer::SpannedToken<'_>],
    q_idx: usize,
) -> Option<(usize, String)> {
    let q_start = tokens[q_idx].span.start;
    if q_start >= 2 && source[..q_start].ends_with("<@") {
        return None;
    }

    let next = q_idx + 1;
    if next >= tokens.len() {
        return None;
    }

    // Untyped `?$var` in a type position becomes `mixed? $var`.
    if matches!(tokens[next].token, Token::Variable(_)) {
        if is_nullable_follower(tokens, next + 1) {
            let var = &source[tokens[next].span.start..tokens[next].span.end];
            return Some((next, format!("mixed? {var}")));
        }
        return None;
    }

    let type_end = type_name_end(tokens, next)?;
    if !is_nullable_follower(tokens, type_end + 1) {
        return None;
    }
    let type_slice = &source[tokens[next].span.start..tokens[type_end].span.end];
    Some((type_end, format!("{type_slice}?")))
}

fn is_type_name_token(token: &Token<'_>) -> bool {
    token.is_type()
        || matches!(
            token,
            Token::Ident(_) | Token::Static | Token::Null | Token::True | Token::False
        )
}

/// Last token index of a base type or qualified name starting at `start`.
fn type_name_end(tokens: &[crate::lexer::SpannedToken<'_>], start: usize) -> Option<usize> {
    if start >= tokens.len() {
        return None;
    }
    let mut i = start;
    if matches!(tokens[i].token, Token::Backslash) {
        i += 1;
        if i >= tokens.len() || !matches!(tokens[i].token, Token::Ident(_)) {
            return None;
        }
    } else if !is_type_name_token(&tokens[i].token) {
        return None;
    }

    if matches!(tokens[i].token, Token::Ident(_)) {
        i += 1;
        while i + 1 < tokens.len()
            && matches!(tokens[i].token, Token::Backslash)
            && matches!(tokens[i + 1].token, Token::Ident(_))
        {
            i += 2;
        }
        return Some(i - 1);
    }
    Some(i)
}

fn is_nullable_follower(tokens: &[crate::lexer::SpannedToken<'_>], idx: usize) -> bool {
    let Some(tok) = tokens.get(idx) else {
        return true;
    };
    match &tok.token {
        Token::Variable(_)
        | Token::Ellipsis
        | Token::Assign
        | Token::Comma
        | Token::CloseParen
        | Token::OpenBrace
        | Token::SemiColon => true,
        Token::Ampersand => matches!(
            tokens.get(idx + 1).map(|t| &t.token),
            Some(Token::Variable(_) | Token::Ellipsis)
        ),
        _ => false,
    }
}

fn is_prop_modifier(tok: &Token<'_>) -> bool {
    matches!(
        tok,
        Token::Public | Token::Protected | Token::Private | Token::Readonly | Token::Static
    ) || matches!(tok, Token::Ident("var"))
}

fn is_comment_token(tok: &Token<'_>) -> bool {
    matches!(tok, Token::DocComment(_) | Token::BlockComment)
}

/// Migrates PHP parameter types (`Type $param`) and class property types (`public Type $prop;`)
/// to RHP colon syntax (`$param: Type`, `public $prop: Type;`).
/// Replace PHP's `function` keyword with `fun` (for named functions, methods, and `use fun` imports)
/// or `fn` (for anonymous closures, stripping `use ($var, ...)` clauses since RHP closures auto-capture).
pub fn migrate_function_keyword(source: &str) -> (String, usize, Vec<String>) {
    let tokens = match Lexer::tokenize(source) {
        Ok(t) => t,
        Err(_) => return (source.to_string(), 0, Vec::new()),
    };
    if tokens.is_empty() {
        return (source.to_string(), 0, Vec::new());
    }

    let n = tokens.len();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut count = 0usize;

    let mut i = 0;
    while i < n {
        if tokens[i].token == Token::Function {
            let fn_span = tokens[i].span;
            let mut j = i + 1;
            while j < n && is_comment_token(&tokens[j].token) {
                j += 1;
            }

            if j < n && tokens[j].token == Token::OpenParen {
                // Anonymous closure: `[static] function (...) [use (...)] [: Ret] { ... }`
                edits.push((fn_span.start, fn_span.end, "fn".to_string()));
                count += 1;

                // Find matching CloseParen for parameter list
                let mut depth = 1usize;
                let mut p = j + 1;
                while p < n && depth > 0 {
                    match tokens[p].token {
                        Token::OpenParen => depth += 1,
                        Token::CloseParen => depth -= 1,
                        _ => {}
                    }
                    if depth > 0 {
                        p += 1;
                    }
                }

                if p < n && tokens[p].token == Token::CloseParen {
                    let close_paren_end = tokens[p].span.end;
                    let mut k = p + 1;
                    while k < n && is_comment_token(&tokens[k].token) {
                        k += 1;
                    }

                    // Check for `use (...)` clause
                    if k < n && tokens[k].token == Token::Use {
                        let mut u_open = k + 1;
                        while u_open < n && is_comment_token(&tokens[u_open].token) {
                            u_open += 1;
                        }
                        if u_open < n && tokens[u_open].token == Token::OpenParen {
                            let mut u_depth = 1usize;
                            let mut u_close = u_open + 1;
                            let mut has_by_ref = false;
                            while u_close < n && u_depth > 0 {
                                match tokens[u_close].token {
                                    Token::OpenParen => u_depth += 1,
                                    Token::CloseParen => u_depth -= 1,
                                    Token::Ampersand => has_by_ref = true,
                                    _ => {}
                                }
                                if u_depth > 0 {
                                    u_close += 1;
                                }
                            }
                            if u_close < n && tokens[u_close].token == Token::CloseParen {
                                if has_by_ref {
                                    warnings.push(format!(
                                        "Line {}: Closure `use (&$...)` by-reference capture is not supported in RHP; `use (...)` was stripped (closures auto-capture by value).",
                                        tokens[k].span.line
                                    ));
                                }
                                edits.push((close_paren_end, tokens[u_close].span.end, String::new()));
                                i = u_close + 1;
                                continue;
                            }
                        }
                    }
                }
            } else {
                // Named function declaration, class/interface/trait/enum method, or `use function ...`
                edits.push((fn_span.start, fn_span.end, "fun".to_string()));
                count += 1;
            }
        }
        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0, warnings);
    }

    edits.sort_by_key(|e| e.0);
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for (start, end, rep) in edits {
        if start >= cursor && end <= source.len() {
            out.push_str(&source[cursor..start]);
            out.push_str(&rep);
            cursor = end;
        }
    }
    out.push_str(&source[cursor..]);
    (out, count, warnings)
}

/// Preserves prefix nullable `?Type` as `$param: ?Type` and `$prop: ?Type`.
pub fn migrate_php_parameter_and_property_types(source: &str) -> (String, usize) {
    let tokens = match Lexer::tokenize(source) {
        Ok(t) => t,
        Err(_) => return (source.to_string(), 0),
    };
    if tokens.is_empty() {
        return (source.to_string(), 0);
    }

    let mut edits: Vec<TextEdit> = Vec::new();
    let n = tokens.len();
    let mut i = 0;
    let mut brace_depth = 0;
    let mut class_depth_stack: Vec<usize> = Vec::new();
    let mut next_open_brace_is_class = false;

    while i < n {
        match &tokens[i].token {
            Token::Class | Token::Trait | Token::Interface | Token::Enum => {
                if !(i > 0 && matches!(tokens[i - 1].token, Token::DoubleColon)) {
                    next_open_brace_is_class = true;
                }
            }
            Token::OpenBrace => {
                brace_depth += 1;
                if next_open_brace_is_class {
                    class_depth_stack.push(brace_depth);
                    next_open_brace_is_class = false;
                }
            }
            Token::CloseBrace => {
                if class_depth_stack.last() == Some(&brace_depth) {
                    class_depth_stack.pop();
                }
                brace_depth = brace_depth.saturating_sub(1);
            }
            Token::Function | Token::Fun | Token::Fn => {
                let mut j = i + 1;
                while j < n && is_comment_token(&tokens[j].token) {
                    j += 1;
                }
                if j < n && matches!(tokens[j].token, Token::Ampersand) {
                    j += 1;
                    while j < n && is_comment_token(&tokens[j].token) {
                        j += 1;
                    }
                }
                if j < n && matches!(tokens[j].token, Token::Ident(_)) {
                    j += 1;
                    while j < n && is_comment_token(&tokens[j].token) {
                        j += 1;
                    }
                }
                if j < n && matches!(tokens[j].token, Token::OpenParen) {
                    let paren_open = j;
                    let mut paren_depth = 1;
                    let mut k = j + 1;
                    while k < n && paren_depth > 0 {
                        match &tokens[k].token {
                            Token::OpenParen => paren_depth += 1,
                            Token::CloseParen => paren_depth -= 1,
                            _ => {}
                        }
                        if paren_depth > 0 {
                            k += 1;
                        }
                    }
                    let paren_close = k;
                    collect_parameter_list_edits(source, &tokens, paren_open + 1, paren_close, &mut edits);
                    i = paren_close;
                }
            }
            tok if is_prop_modifier(tok) && class_depth_stack.last() == Some(&brace_depth) =>
            {
                let mut m_end = i;
                while m_end < n
                    && (is_prop_modifier(&tokens[m_end].token)
                        || is_comment_token(&tokens[m_end].token))
                {
                    m_end += 1;
                }
                if m_end < n && !matches!(tokens[m_end].token, Token::Function | Token::Fun | Token::Const | Token::Use) {
                    let mut stmt_end = m_end;
                    let mut p_depth = 0;
                    let mut b_depth = 0;
                    while stmt_end < n {
                        match &tokens[stmt_end].token {
                            Token::OpenParen => p_depth += 1,
                            Token::CloseParen => if p_depth > 0 { p_depth -= 1; },
                            Token::OpenBracket => b_depth += 1,
                            Token::CloseBracket => if b_depth > 0 { b_depth -= 1; },
                            Token::SemiColon if p_depth == 0 && b_depth == 0 => break,
                            Token::OpenBrace if p_depth == 0 && b_depth == 0 => break,
                            _ => {}
                        }
                        stmt_end += 1;
                    }
                    collect_property_edits(source, &tokens, m_end, stmt_end, &mut edits);
                    i = stmt_end;
                }
            }
            _ => {}
        }
        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    edits.dedup_by(|a, b| a.start == b.start && a.end == b.end);

    let count = edits.len();
    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

fn collect_parameter_list_edits(
    source: &str,
    tokens: &[crate::lexer::SpannedToken<'_>],
    start: usize,
    end: usize,
    edits: &mut Vec<TextEdit>,
) {
    let mut p_start = start;
    let mut paren_depth = 0;
    let mut bracket_depth = 0;
    let mut brace_depth = 0;

    for idx in start..=end {
        let is_comma_or_end = if idx == end {
            true
        } else {
            match &tokens[idx].token {
                Token::OpenParen => { paren_depth += 1; false }
                Token::CloseParen => { if paren_depth > 0 { paren_depth -= 1; } false }
                Token::OpenBracket => { bracket_depth += 1; false }
                Token::CloseBracket => { if bracket_depth > 0 { bracket_depth -= 1; } false }
                Token::OpenBrace => { brace_depth += 1; false }
                Token::CloseBrace => { if brace_depth > 0 { brace_depth -= 1; } false }
                Token::Comma if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => true,
                _ => false,
            }
        };

        if is_comma_or_end {
            let p_end = idx;
            if p_start < p_end {
                migrate_single_parameter(source, tokens, p_start, p_end, edits);
            }
            p_start = idx + 1;
        }
    }
}

fn migrate_single_parameter(
    source: &str,
    tokens: &[crate::lexer::SpannedToken<'_>],
    start: usize,
    end: usize,
    edits: &mut Vec<TextEdit>,
) {
    let mut k = start;
    // 1. Skip leading/interleaved comments, attribute blocks (#[...]), and constructor promotion modifiers
    loop {
        while k < end && is_comment_token(&tokens[k].token) {
            k += 1;
        }
        if k < end && matches!(tokens[k].token, Token::AttributeStart) {
            k += 1;
            let mut b_depth = 1;
            while k < end && b_depth > 0 {
                match &tokens[k].token {
                    Token::OpenBracket => b_depth += 1,
                    Token::CloseBracket => b_depth -= 1,
                    _ => {}
                }
                k += 1;
            }
            continue;
        }
        if k < end
            && matches!(
                tokens[k].token,
                Token::Public | Token::Protected | Token::Private | Token::Readonly
            )
        {
            k += 1;
            continue;
        }
        break;
    }

    let type_start_idx = k;

    // 3. Find the parameter variable (at depth 0 before any Assign `=`)
    let mut var_idx = None;
    let mut p_depth = 0;
    let mut b_depth = 0;
    let mut curr = k;
    while curr < end {
        match &tokens[curr].token {
            Token::OpenParen => p_depth += 1,
            Token::CloseParen => if p_depth > 0 { p_depth -= 1; },
            Token::OpenBracket => b_depth += 1,
            Token::CloseBracket => if b_depth > 0 { b_depth -= 1; },
            Token::Assign if p_depth == 0 && b_depth == 0 => break,
            Token::Variable(_) if p_depth == 0 && b_depth == 0 => {
                var_idx = Some(curr);
                break;
            }
            _ => {}
        }
        curr += 1;
    }

    let Some(v_idx) = var_idx else { return };

    // Check if '&' or '...' precedes v_idx
    let mut var_start_idx = v_idx;
    if var_start_idx > k && matches!(tokens[var_start_idx - 1].token, Token::Ellipsis) {
        var_start_idx -= 1;
    }
    if var_start_idx > k && matches!(tokens[var_start_idx - 1].token, Token::Ampersand) {
        var_start_idx -= 1;
    }

    // Check if there is already a colon after v_idx: `$x: Type`
    if v_idx + 1 < end && matches!(tokens[v_idx + 1].token, Token::Colon) {
        return;
    }

    if type_start_idx < var_start_idx {
        let type_start = tokens[type_start_idx].span.start;
        let type_end = tokens[var_start_idx - 1].span.end;
        let var_start = tokens[var_start_idx].span.start;
        let var_end = tokens[v_idx].span.end;

        let type_slice = source[type_start..type_end].trim();
        let var_slice = &source[var_start..var_end];

        let replacement = if type_slice == "?" {
            format!("{var_slice}: mixed")
        } else {
            format!("{var_slice}: {type_slice}")
        };

        edits.push(TextEdit {
            start: type_start,
            end: var_end,
            replacement,
        });
    }
}

fn collect_property_edits(
    source: &str,
    tokens: &[crate::lexer::SpannedToken<'_>],
    start: usize,
    end: usize,
    edits: &mut Vec<TextEdit>,
) {
    if start >= end {
        return;
    }

    // Find the property variable before '=' or ';' at depth 0
    let mut var_idx = None;
    let mut p_depth = 0;
    let mut b_depth = 0;
    let mut curr = start;

    while curr < end {
        match &tokens[curr].token {
            Token::OpenParen => p_depth += 1,
            Token::CloseParen => if p_depth > 0 { p_depth -= 1; },
            Token::OpenBracket => b_depth += 1,
            Token::CloseBracket => if b_depth > 0 { b_depth -= 1; },
            Token::Assign if p_depth == 0 && b_depth == 0 => break,
            Token::SemiColon if p_depth == 0 && b_depth == 0 => break,
            Token::Variable(_) if p_depth == 0 && b_depth == 0 => {
                var_idx = Some(curr);
                break;
            }
            _ => {}
        }
        curr += 1;
    }

    let Some(v_idx) = var_idx else { return };

    // Check if already in colon syntax: `$x: Type`
    if v_idx + 1 < end && matches!(tokens[v_idx + 1].token, Token::Colon) {
        return;
    }

    if v_idx > start {
        let type_start = tokens[start].span.start;
        let type_end = tokens[v_idx - 1].span.end;
        let var_start = tokens[v_idx].span.start;
        let var_end = tokens[v_idx].span.end;

        let type_slice = source[type_start..type_end].trim();
        let var_slice = &source[var_start..var_end];

        let replacement = if type_slice == "?" {
            format!("{var_slice}: mixed")
        } else {
            format!("{var_slice}: {type_slice}")
        };

        edits.push(TextEdit {
            start: type_start,
            end: var_end,
            replacement,
        });
    }
}

pub fn migrate_named_arguments(source: &str) -> (String, usize) {
    migrate_named_arguments_with_context(source, &HashMap::new())
}

/// Migrate named arguments across a PHP source string with additional context signatures.
pub fn migrate_named_arguments_with_context(
    source: &str,
    extra_signatures: &HashMap<String, Vec<String>>,
) -> (String, usize) {
    let mut current = source.to_string();
    let mut total_count = 0;
    let _ = extra_signatures;

    let mut iteration = 0;
    while iteration < 50 {
        iteration += 1;
        let mask = build_code_mask(&current);
        let bytes = current.as_bytes();
        let n = bytes.len();

        let mut edits: Vec<TextEdit> = Vec::new();
        let mut i = 0;

        while i < n {
            if !mask[i] || bytes[i] != b'(' {
                i += 1;
                continue;
            }

            let open_paren = i;

            // Check if this paren is inside an attribute annotation (e.g. #[Route(path: "/api")])
            if is_inside_attribute_at(&current, &mask, open_paren) {
                i += 1;
                continue;
            }

            // Extract callee name preceding open paren. A named rewrite still runs for unknown callees.
            if extract_callee_preceding_paren(&current, &mask, open_paren).is_none() {
                i += 1;
                continue;
            }

            // Find matching closing paren
            let close_paren = match find_matching_paren(&current, &mask, open_paren) {
                Some(cp) => cp,
                None => {
                    i += 1;
                    continue;
                }
            };

            let args_str = &current[open_paren + 1..close_paren];
            let raw_args = split_call_args(args_str);

            let mut parsed_args = Vec::new();
            let mut has_named = false;
            for arg in &raw_args {
                let (opt_name, val) = parse_named_arg(arg);
                if opt_name.is_some() {
                    has_named = true;
                }
                parsed_args.push((opt_name, val));
            }

            if !has_named {
                i += 1;
                continue;
            }

            // If this call contains nested calls that still have named arguments, skip outer in this pass
            if has_nested_named_arg_call(args_str) {
                i += 1;
                continue;
            }

            let multiline = args_str.contains('\n');
            let indent = detect_indent(args_str);
            let had_trailing_comma = args_str.trim_end().ends_with(',');

            let final_slots: Vec<String> = parsed_args
                .into_iter()
                .map(|(opt_name, val)| match opt_name {
                    Some(name) => format!("'{name}' => {val}"),
                    None => val,
                })
                .collect();
            let formatted = format_call_args(&final_slots, multiline, &indent, had_trailing_comma);

            edits.push(TextEdit {
                start: open_paren + 1,
                end: close_paren,
                replacement: formatted,
            });

            i = close_paren + 1;
        }

        if edits.is_empty() {
            break;
        }

        total_count += edits.len();
        edits.sort_by(|a, b| b.start.cmp(&a.start));
        for edit in edits {
            current.replace_range(edit.start..edit.end, &edit.replacement);
        }
    }

    (current, total_count)
}

fn byte_offset_to_line(source: &str, offset: usize) -> usize {
    let limit = offset.min(source.len());
    source[..limit].chars().filter(|&c| c == '\n').count() + 1
}

/// Swap arguments at normal positional call sites for reordered functions,
/// and emit detailed warnings for tricky call sites (e.g. argument unpacking `...`, callbacks, dynamic calls).
pub fn swap_positional_calls_and_warn_tricky(
    source: &str,
    reordered_fns: &[ReorderedFunctionInfo],
) -> (String, Vec<String>, usize) {
    let mut warnings = Vec::new();
    let mut current = source.to_string();
    let mut swapped_count = 0;

    if reordered_fns.is_empty() {
        return (current, warnings, 0);
    }

    let mut fn_map: HashMap<String, &ReorderedFunctionInfo> = HashMap::new();
    for f in reordered_fns {
        fn_map.insert(f.name.clone(), f);
        warnings.push(format!(
            "WARNING: Parameter order changed for '{}'. Please inspect non-named call sites of '{}()' for argument alignment.",
            f.old_signature, f.name
        ));
    }

    let mask = build_code_mask(&current);
    let bytes = current.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();

    let callback_dispatchers = [
        "call_user_func",
        "call_user_func_array",
        "array_map",
        "array_filter",
        "usort",
        "register_shutdown_function",
    ];

    let mut i = 0;
    while i < n {
        if !mask[i] || bytes[i] != b'(' {
            i += 1;
            continue;
        }

        let open_paren = i;
        if is_inside_attribute_at(&current, &mask, open_paren) {
            i += 1;
            continue;
        }

        let (full_callee, simple_callee) = match extract_callee_preceding_paren(&current, &mask, open_paren) {
            Some(c) => c,
            None => {
                i += 1;
                continue;
            }
        };

        let close_paren = match find_matching_paren(&current, &mask, open_paren) {
            Some(cp) => cp,
            None => {
                i += 1;
                continue;
            }
        };

        let args_str = &current[open_paren + 1..close_paren];
        let call_line = byte_offset_to_line(&current, open_paren);

        // 1. Check callback dispatchers (e.g. call_user_func('myfun', ...))
        if callback_dispatchers.contains(&simple_callee.as_str()) {
            for (fn_name, info) in &fn_map {
                let needle1 = format!("'{}'", fn_name);
                let needle2 = format!("\"{}\"", fn_name);
                if args_str.contains(&needle1) || args_str.contains(&needle2) {
                    warnings.push(format!(
                        "WARNING: Parameter order changed for '{}'. Tricky call site using callback ({}) cannot be automatically reordered at line {}. Please inspect this call site for argument alignment.",
                        info.name, simple_callee, call_line
                    ));
                }
            }
            i = close_paren + 1;
            continue;
        }

        // 2. Check direct calls to reordered functions
        let target_info = fn_map.get(&simple_callee).or_else(|| fn_map.get(&full_callee));
        if let Some(info) = target_info {
            // Check if call has tricky syntax: argument unpacking `...`
            if args_str.contains("...") {
                warnings.push(format!(
                    "WARNING: Parameter order changed for '{}'. Tricky call site using argument unpacking (...) cannot be automatically reordered at line {}. Please inspect this call site for argument alignment.",
                    info.name, call_line
                ));
                i = close_paren + 1;
                continue;
            }

            let raw_args = split_call_args(args_str);
            // Check if call has named arguments (handled by migrate_named_arguments_with_context)
            let has_named = raw_args.iter().any(|arg| parse_named_arg(arg).0.is_some());
            if has_named {
                i = close_paren + 1;
                continue;
            }

            if raw_args.is_empty() {
                i = close_paren + 1;
                continue;
            }

            // Normal positional call site: swap arguments to match info.new_params
            let mut arg_by_old_name: HashMap<String, String> = HashMap::new();
            for (arg_idx, arg_val) in raw_args.iter().enumerate() {
                if arg_idx < info.old_params.len() {
                    let old_param_clean = info.old_params[arg_idx].trim_start_matches('$').to_string();
                    arg_by_old_name.insert(old_param_clean, arg_val.trim().to_string());
                }
            }

            let mut new_slots: Vec<Option<String>> = vec![None; info.new_params.len()];
            for (new_idx, param_name) in info.new_params.iter().enumerate() {
                let param_clean = param_name.trim_start_matches('$');
                if let Some(val) = arg_by_old_name.get(param_clean) {
                    new_slots[new_idx] = Some(val.clone());
                }
            }

            let mut extra_args = Vec::new();
            if raw_args.len() > info.old_params.len() {
                for extra in &raw_args[info.old_params.len()..] {
                    extra_args.push(extra.trim().to_string());
                }
            }

            let max_idx = new_slots.iter().rposition(|s| s.is_some());
            let mut final_args = Vec::new();
            if let Some(max_i) = max_idx {
                for j in 0..=max_i {
                    final_args.push(new_slots[j].clone().unwrap_or_default());
                }
            }
            final_args.extend(extra_args);

            let multiline = args_str.contains('\n');
            let indent = detect_indent(args_str);
            let trailing_comma = args_str.trim_end().ends_with(',');
            let formatted = format_call_args(&final_args, multiline, &indent, trailing_comma);

            if formatted != args_str {
                edits.push(TextEdit {
                    start: open_paren + 1,
                    end: close_paren,
                    replacement: formatted,
                });
                swapped_count += 1;
            }
        }

        i = close_paren + 1;
    }

    if !edits.is_empty() {
        edits.sort_by(|a, b| b.start.cmp(&a.start));
        edits.dedup_by(|a, b| a.start == b.start && a.end == b.end);
        for edit in edits {
            if edit.end <= current.len() && edit.start <= edit.end {
                current.replace_range(edit.start..edit.end, &edit.replacement);
            }
        }
    }

    (current, warnings, swapped_count)
}

/// Recursively collect function and method parameter signatures across all PHP/RHP files in a directory.
pub fn collect_signatures_recursive(
    dir: &Path,
    signatures: &mut HashMap<String, Vec<String>>,
) -> io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();

        if path.is_dir() {
            if name == "target" || name == ".git" || name == "vendor" || name == "node_modules" {
                continue;
            }
            collect_signatures_recursive(&path, signatures)?;
        } else if is_php_or_rhp_file(&path) {
            if let Ok(content) = fs::read_to_string(&path) {
                let file_sigs = extract_function_signatures(&content);
                signatures.extend(file_sigs);
            }
        }
    }

    Ok(())
}

/// Extract function, class method, and constructor parameter signatures from source code.
/// Ensures parameter lists are normalized with required parameters preceding optional ones.
pub fn extract_function_signatures(source: &str) -> HashMap<String, Vec<String>> {
    let mut map = HashMap::new();
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();

    let mut i = 0;
    let mut current_class: Option<String> = None;
    let mut brace_depth = 0;
    let mut class_brace_depth: Option<usize> = None;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        if bytes[i] == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        } else if bytes[i] == b'}' {
            if brace_depth > 0 {
                brace_depth -= 1;
            }
            if let Some(target) = class_brace_depth {
                if brace_depth < target {
                    current_class = None;
                    class_brace_depth = None;
                }
            }
            i += 1;
            continue;
        }

        // Check for class, interface, trait, or enum declaration
        let is_class_kw = (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
            && ((bytes[i..].starts_with(b"class") && (i + 5 == n || !bytes[i + 5].is_ascii_alphanumeric() && bytes[i + 5] != b'_'))
                || (bytes[i..].starts_with(b"interface") && (i + 9 == n || !bytes[i + 9].is_ascii_alphanumeric() && bytes[i + 9] != b'_'))
                || (bytes[i..].starts_with(b"trait") && (i + 5 == n || !bytes[i + 5].is_ascii_alphanumeric() && bytes[i + 5] != b'_'))
                || (bytes[i..].starts_with(b"enum") && (i + 4 == n || !bytes[i + 4].is_ascii_alphanumeric() && bytes[i + 4] != b'_')));

        if is_class_kw {
            let kw_len = if bytes[i..].starts_with(b"interface") {
                9
            } else if bytes[i..].starts_with(b"enum") {
                4
            } else {
                5
            };
            let mut p = i + kw_len;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }
            let name_start = p;
            while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_') {
                p += 1;
            }
            if p > name_start {
                let name = source[name_start..p].to_string();
                current_class = Some(name);
                class_brace_depth = Some(brace_depth + 1);
            }
            i = p;
            continue;
        }

        // Check for function declaration (`fun` or `function`)
        let kw_len = if (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
            && bytes[i..].starts_with(b"function")
            && (i + 8 == n || !bytes[i + 8].is_ascii_alphanumeric() && bytes[i + 8] != b'_')
        {
            Some(8)
        } else if (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
            && bytes[i..].starts_with(b"fun")
            && (i + 3 == n || !bytes[i + 3].is_ascii_alphanumeric() && bytes[i + 3] != b'_')
        {
            Some(3)
        } else {
            None
        };

        if let Some(len) = kw_len {
            let mut p = i + len;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }
            if p < n && bytes[p] == b'&' {
                p += 1;
                while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                    p += 1;
                }
            }
            let name_start = p;
            while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_') {
                p += 1;
            }
            let func_name = if p > name_start {
                source[name_start..p].to_string()
            } else {
                String::new()
            };

            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }

            if p < n && bytes[p] == b'(' {
                let open_paren = p;
                if let Some(close_paren) = find_matching_paren(source, &mask, open_paren) {
                    let params_str = &source[open_paren + 1..close_paren];
                    let params = parse_param_definition_names(params_str);
                    if !func_name.is_empty() {
                        if let Some(ref cls) = current_class {
                            if func_name == "__construct" {
                                map.insert(cls.clone(), params.clone());
                                map.insert(format!("{}::__construct", cls), params.clone());
                            }
                            map.insert(format!("{}::{}", cls, func_name), params.clone());
                            map.insert(func_name.clone(), params.clone());
                        } else {
                            map.insert(func_name.clone(), params.clone());
                        }
                    }
                    i = close_paren + 1;
                    continue;
                }
            }
            i = p;
            continue;
        }

        i += 1;
    }

    map
}

/// Build parameter mapping for built-in PHP functions from facade definitions and PHP 8 standard library.
pub fn build_builtin_parameter_map() -> HashMap<String, Vec<String>> {
    let mut map = HashMap::new();

    // 1. Populate from LEGACY_PHP_FUNCTIONS
    for mapping in LEGACY_PHP_FUNCTIONS {
        let sig = mapping.rhp_signature;
        if let Some(open) = sig.find('(') {
            if let Some(close) = sig.rfind(')') {
                let params_str = &sig[open + 1..close];
                let params = parse_param_definition_names(params_str);
                if !params.is_empty() {
                    map.insert(mapping.php_name.to_string(), params.clone());
                    map.insert(mapping.rhp_method.to_string(), params.clone());
                    let full_facade_method = format!("{}::{}", mapping.rhp_facade, mapping.rhp_method);
                    map.insert(full_facade_method, params);
                }
            }
        }
    }

    // 2. Comprehensive standard PHP functions with their official PHP 8 parameter names
    let standard_fns: &[(&str, &[&str])] = &[
        ("htmlspecialchars", &["string", "flags", "encoding", "double_encode"]),
        ("setcookie", &["name", "value", "expires_or_options", "path", "domain", "secure", "httponly"]),
        ("setrawcookie", &["name", "value", "expires_or_options", "path", "domain", "secure", "httponly"]),
        ("explode", &["separator", "string", "limit"]),
        ("implode", &["separator", "array"]),
        ("in_array", &["needle", "haystack", "strict"]),
        ("array_search", &["needle", "haystack", "strict"]),
        ("str_contains", &["haystack", "needle"]),
        ("str_starts_with", &["haystack", "needle"]),
        ("str_ends_with", &["haystack", "needle"]),
        ("str_replace", &["search", "replace", "subject", "count"]),
        ("substr", &["string", "offset", "length"]),
        ("strlen", &["string"]),
        ("number_format", &["num", "decimals", "decimal_separator", "thousands_separator"]),
        ("date", &["format", "timestamp"]),
        ("round", &["num", "precision", "mode"]),
        ("preg_match", &["pattern", "subject", "matches", "flags", "offset"]),
        ("preg_replace", &["pattern", "replacement", "subject", "limit", "count"]),
        ("json_encode", &["value", "flags", "depth"]),
        ("json_decode", &["json", "associative", "depth", "flags"]),
        ("password_hash", &["password", "algo", "options"]),
        ("password_verify", &["password", "hash"]),
        ("range", &["start", "end", "step"]),
        ("array_fill", &["start_index", "count", "value"]),
        ("array_pad", &["array", "length", "value"]),
        ("array_chunk", &["array", "length", "preserve_keys"]),
        ("array_column", &["array", "column_key", "index_key"]),
        ("array_key_exists", &["key", "array"]),
        ("array_combine", &["keys", "values"]),
        ("array_slice", &["array", "offset", "length", "preserve_keys"]),
        ("array_splice", &["array", "offset", "length", "replacement"]),
        ("header", &["header", "replace", "response_code"]),
        ("http_response_code", &["response_code"]),
        ("file_get_contents", &["filename", "use_include_path", "context", "offset", "length"]),
        ("file_put_contents", &["filename", "data", "flags", "context"]),
        ("fopen", &["filename", "mode", "use_include_path", "context"]),
        ("fclose", &["stream"]),
        ("fread", &["stream", "length"]),
        ("fwrite", &["stream", "data", "length"]),
        ("trim", &["string", "characters"]),
        ("ltrim", &["string", "characters"]),
        ("rtrim", &["string", "characters"]),
        ("microtime", &["as_float"]),
        ("sleep", &["seconds"]),
        ("usleep", &["microseconds"]),
        ("strpos", &["haystack", "needle", "offset"]),
        ("strrpos", &["haystack", "needle", "offset"]),
        ("stripos", &["haystack", "needle", "offset"]),
        ("strripos", &["haystack", "needle", "offset"]),
        ("str_pad", &["string", "length", "pad_string", "pad_type"]),
        ("str_repeat", &["string", "times"]),
        ("str_split", &["string", "length"]),
        ("count", &["value", "mode"]),
    ];

    for &(fn_name, params) in standard_fns {
        map.insert(fn_name.to_string(), params.iter().map(|s| s.to_string()).collect());
    }

    map
}

fn parse_param_definition_names(params_str: &str) -> Vec<String> {
    let chunks = split_call_args(params_str);
    let mut names = Vec::new();

    for chunk in chunks {
        let trimmed = chunk.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Split on '=' to distinguish parameter declaration from default value
        let decl_part = trimmed.split('=').next().unwrap_or(trimmed);

        // Find '$' followed by identifier
        if let Some(pos) = decl_part.find('$') {
            let after_dollar = &decl_part[pos + 1..];
            let name_end = after_dollar
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(after_dollar.len());
            let name = &after_dollar[..name_end];
            if !name.is_empty() {
                names.push(name.to_string());
            }
        }
    }

    names
}

fn find_matching_paren(source: &str, mask: &[bool], open_paren: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    if open_paren >= n || bytes[open_paren] != b'(' {
        return None;
    }

    let mut depth = 1;
    let mut i = open_paren + 1;
    while i < n {
        if mask[i] {
            if bytes[i] == b'(' {
                depth += 1;
            } else if bytes[i] == b')' {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        i += 1;
    }

    None
}

fn is_inside_attribute_at(source: &str, mask: &[bool], open_paren: usize) -> bool {
    let bytes = source.as_bytes();
    let mut p = open_paren;
    let mut bracket_depth = 0;

    while p > 0 {
        p -= 1;
        if !mask[p] {
            continue;
        }
        if bytes[p] == b']' {
            bracket_depth += 1;
        } else if bytes[p] == b'[' && p > 0 && bytes[p - 1] == b'#' {
            if bracket_depth == 0 {
                return true;
            }
            bracket_depth -= 1;
            p -= 1;
        } else if bytes[p] == b';' || bytes[p] == b'{' || bytes[p] == b'}' {
            break;
        }
    }

    false
}

fn extract_callee_preceding_paren(source: &str, _mask: &[bool], open_paren: usize) -> Option<(String, String)> {
    let bytes = source.as_bytes();
    if open_paren == 0 {
        return None;
    }

    let mut p = open_paren;
    while p > 0 && (bytes[p - 1] == b' ' || bytes[p - 1] == b'\t' || bytes[p - 1] == b'\r' || bytes[p - 1] == b'\n') {
        p -= 1;
    }
    if p == 0 {
        return None;
    }

    // Must be identifier char
    if !bytes[p - 1].is_ascii_alphanumeric() && bytes[p - 1] != b'_' {
        return None;
    }

    let id_end = p;
    while p > 0 && (bytes[p - 1].is_ascii_alphanumeric() || bytes[p - 1] == b'_' || bytes[p - 1] == b'\\') {
        p -= 1;
    }
    let id_start = p;
    let raw_ident = &source[id_start..id_end];
    let simple_name = raw_ident.trim_start_matches('\\').to_string();

    // Check if simple_name is a non-call keyword
    let non_call_keywords = [
        "if", "elseif", "while", "for", "foreach", "switch", "match", "catch",
        "declare", "fun", "function", "fn", "return", "echo", "print", "list", "array",
        "isset", "empty", "unset", "eval", "include", "include_once", "require", "require_once",
    ];
    if non_call_keywords.contains(&simple_name.as_str()) {
        return None;
    }

    // Check what precedes raw_ident
    let mut q = id_start;
    while q > 0 && (bytes[q - 1] == b' ' || bytes[q - 1] == b'\t' || bytes[q - 1] == b'\r' || bytes[q - 1] == b'\n') {
        q -= 1;
    }

    // If preceded by 'fun' or 'function', this is a declaration, not a call
    if (q >= 8 && &bytes[q - 8..q] == b"function" && (q == 8 || !bytes[q - 9].is_ascii_alphanumeric() && bytes[q - 9] != b'_'))
        || (q >= 3 && &bytes[q - 3..q] == b"fun" && (q == 3 || !bytes[q - 4].is_ascii_alphanumeric() && bytes[q - 4] != b'_'))
    {
        return None;
    }

    if q >= 2 && &bytes[q - 2..q] == b"::" {
        // Class::method
        let mut c = q - 2;
        while c > 0 && (bytes[c - 1] == b' ' || bytes[c - 1] == b'\t' || bytes[c - 1] == b'\r' || bytes[c - 1] == b'\n') {
            c -= 1;
        }
        let class_end = c;
        while c > 0 && (bytes[c - 1].is_ascii_alphanumeric() || bytes[c - 1] == b'_' || bytes[c - 1] == b'\\') {
            c -= 1;
        }
        let class_name = source[c..class_end].trim_start_matches('\\');
        let full = format!("{}::{}", class_name, simple_name);
        return Some((full, simple_name));
    }

    Some((simple_name.clone(), simple_name))
}

fn split_call_args(args_str: &str) -> Vec<String> {
    let mut args = Vec::new();
    let bytes = args_str.as_bytes();
    let n = bytes.len();
    let mask = build_code_mask(args_str);

    let mut start = 0;
    let mut paren_depth = 0;
    let mut bracket_depth = 0;
    let mut brace_depth = 0;

    let mut i = 0;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        match bytes[i] {
            b'(' => paren_depth += 1,
            b')' => {
                if paren_depth > 0 {
                    paren_depth -= 1;
                }
            }
            b'[' => bracket_depth += 1,
            b']' => {
                if bracket_depth > 0 {
                    bracket_depth -= 1;
                }
            }
            b'{' => brace_depth += 1,
            b'}' => {
                if brace_depth > 0 {
                    brace_depth -= 1;
                }
            }
            b',' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                args.push(args_str[start..i].to_string());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }

    if start < n || (start == n && !args.is_empty()) {
        let remainder = &args_str[start..];
        if !remainder.trim().is_empty() {
            args.push(remainder.to_string());
        }
    }

    args
}

fn parse_named_arg(arg_str: &str) -> (Option<String>, String) {
    let trimmed = arg_str.trim();
    let bytes = trimmed.as_bytes();
    let n = bytes.len();
    if n == 0 {
        return (None, String::new());
    }

    if bytes[0].is_ascii_alphabetic() || bytes[0] == b'_' {
        let mut p = 0;
        while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_') {
            p += 1;
        }
        let name = &trimmed[0..p];
        let mut after = p;
        while after < n && (bytes[after] == b' ' || bytes[after] == b'\t' || bytes[after] == b'\r' || bytes[after] == b'\n') {
            after += 1;
        }
        if after < n && bytes[after] == b':' && (after + 1 == n || bytes[after + 1] != b':') {
            let val = trimmed[after + 1..].trim();
            return (Some(name.to_string()), val.to_string());
        }
    }

    (None, trimmed.to_string())
}

fn has_nested_named_arg_call(args_str: &str) -> bool {
    let mask = build_code_mask(args_str);
    let bytes = args_str.as_bytes();
    let n = bytes.len();

    let mut i = 0;
    while i < n {
        if mask[i] && bytes[i] == b'(' {
            if let Some(close) = find_matching_paren(args_str, &mask, i) {
                let inner = &args_str[i + 1..close];
                let inner_args = split_call_args(inner);
                for arg in inner_args {
                    let (opt_name, _) = parse_named_arg(&arg);
                    if opt_name.is_some() {
                        return true;
                    }
                }
                i = close + 1;
                continue;
            }
        }
        i += 1;
    }

    false
}

fn detect_indent(args_str: &str) -> String {
    for line in args_str.lines().skip(1) {
        let trimmed = line.trim_start();
        if !trimmed.is_empty() {
            let indent_len = line.len() - trimmed.len();
            return line[..indent_len].to_string();
        }
    }
    "    ".to_string()
}

fn remove_explicit_void_returns(source: &str) -> (String, usize) {
    use crate::ast::expr::ExprKind;
    use crate::ast::stmt::{ClassMemberKind, StmtKind};
    use crate::ast::types::TypeHintKind;
    use crate::ast::visitor::{walk_expr, walk_stmt, AstVisitor};
    use crate::ast::Program;

    let program = match crate::parser::parse(source) {
        Ok(program) => program,
        Err(_) => return (source.to_string(), 0),
    };

    struct VoidReturnSpanVisitor<'a> {
        ranges: &'a mut Vec<(usize, usize)>,
    }

    impl VoidReturnSpanVisitor<'_> {
        fn note_return(&mut self, hint: Option<&crate::ast::types::TypeHint<'_>>) {
            let Some(hint) = hint else {
                return;
            };
            if matches!(&hint.kind, TypeHintKind::Named(ident) if ident.name.eq_ignore_ascii_case("void")) {
                self.ranges.push((hint.span.start, hint.span.end));
            }
        }
    }

    impl<'s> AstVisitor<'s> for VoidReturnSpanVisitor<'_> {
        fn visit_stmt(&mut self, stmt: &crate::ast::stmt::Stmt<'s>) {
            match &stmt.kind {
                StmtKind::FunctionDecl(func) => self.note_return(func.return_type.as_ref()),
                StmtKind::ClassDecl(cls) => {
                    for member in &cls.members {
                        if let ClassMemberKind::Method(method) = &member.kind {
                            self.note_return(method.function.return_type.as_ref());
                        }
                    }
                }
                StmtKind::InterfaceDecl(iface) => {
                    for method in &iface.methods {
                        self.note_return(method.function.return_type.as_ref());
                    }
                }
                StmtKind::TraitDecl(tr) => {
                    for member in &tr.members {
                        if let ClassMemberKind::Method(method) = &member.kind {
                            self.note_return(method.function.return_type.as_ref());
                        }
                    }
                }
                StmtKind::EnumDecl(enm) => {
                    for method in &enm.methods {
                        self.note_return(method.function.return_type.as_ref());
                    }
                }
                _ => {}
            }
            walk_stmt(self, stmt);
            if let StmtKind::InterfaceDecl(iface) = &stmt.kind {
                for method in &iface.methods {
                    if let Some(body) = &method.function.body {
                        for inner in body {
                            self.visit_stmt(inner);
                        }
                    }
                }
            }
        }

        fn visit_expr(&mut self, expr: &crate::ast::expr::Expr<'s>) {
            match &expr.kind {
                ExprKind::ArrowFunction { return_type, .. } | ExprKind::Closure { return_type, .. } => {
                    self.note_return(return_type.as_ref());
                }
                ExprKind::AnonymousClass { class_decl, .. } => {
                    for member in &class_decl.members {
                        if let ClassMemberKind::Method(method) = &member.kind {
                            self.note_return(method.function.return_type.as_ref());
                        }
                    }
                }
                _ => {}
            }
            walk_expr(self, expr);
        }
    }

    let mut ranges = Vec::new();
    {
        let mut visitor = VoidReturnSpanVisitor { ranges: &mut ranges };
        let program_ref: &Program<'_> = &program;
        visitor.visit_program(program_ref);
    }
    if ranges.is_empty() {
        return (source.to_string(), 0);
    }

    let mut edits = Vec::new();
    for (start, end) in ranges {
        if let Some(range) = void_annotation_range(source, start, end) {
            edits.push(range);
        }
    }
    edits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    edits.dedup();
    let count = edits.len();
    let mut result = source.to_string();
    for (start, end) in edits {
        if start < end && end <= result.len() {
            result.replace_range(start..end, "");
        }
    }
    (result, count)
}

fn void_annotation_range(source: &str, hint_start: usize, hint_end: usize) -> Option<(usize, usize)> {
    let bytes = source.as_bytes();
    if hint_end > bytes.len() || hint_start > hint_end {
        return None;
    }
    let mut op_end = hint_start;
    while op_end > 0 && bytes[op_end - 1].is_ascii_whitespace() {
        op_end -= 1;
    }
    let op_start = if op_end >= 2 && bytes[op_end - 2] == b'-' && bytes[op_end - 1] == b'>' {
        op_end - 2
    } else if op_end >= 1 && bytes[op_end - 1] == b':' {
        op_end - 1
    } else {
        return None;
    };
    let mut start = op_start;
    while start > 0 && (bytes[start - 1] == b' ' || bytes[start - 1] == b'\t') {
        start -= 1;
    }
    Some((start, hint_end))
}

fn format_call_args(slots: &[String], multiline: bool, indent: &str, had_trailing_comma: bool) -> String {
    if slots.is_empty() {
        return String::new();
    }
    if multiline {
        let mut out = String::new();
        out.push('\n');
        for (i, slot) in slots.iter().enumerate() {
            out.push_str(indent);
            out.push_str(slot);
            if i + 1 < slots.len() || had_trailing_comma {
                out.push(',');
            }
            out.push('\n');
        }
        out
    } else {
        let mut out = String::new();
        for (i, slot) in slots.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(slot);
        }
        out
    }
}

pub fn check_rune_and_ctype_usage(source: &str) -> Vec<String> {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut warnings = Vec::new();
    let ctype_funcs = [
        "ctype_digit",
        "ctype_alpha",
        "ctype_alnum",
        "ctype_space",
        "ctype_upper",
        "ctype_lower",
        "ctype_punct",
        "ctype_cntrl",
    ];

    let mut i = 0;
    while i < n {
        if !mask[i] || !bytes[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }

        let start = i;
        while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        let ident = &source[start..i];

        if ctype_funcs.contains(&ident) {
            let line = byte_offset_to_line(source, start);
            warnings.push(format!(
                "NOTICE: '{}()' only checks ASCII characters at line {}. For full Unicode character inspection, consider using 'Rune::is*()' or 'Str::*()'.",
                ident, line
            ));
        }
    }
    warnings
}

// =========================================================================
// Step 0.0001: Transpile PHP Template Tags to Rade Directives
// =========================================================================

fn extract_escaped_expr(inner: &str) -> String {
    let s = inner.trim().trim_end_matches(';').trim();
    let lower = s.to_ascii_lowercase();
    let func = if lower.starts_with("htmlspecialchars") {
        Some("htmlspecialchars")
    } else if lower.starts_with("htmlentities") {
        Some("htmlentities")
    } else {
        None
    };

    if let Some(f) = func {
        let after_f = s[f.len()..].trim_start();
        if after_f.starts_with('(') && after_f.ends_with(')') {
            let inside = after_f[1..after_f.len() - 1].trim();
            let mut depth = 0;
            let mut in_single = false;
            let mut in_double = false;
            let mut first_arg_end = inside.len();

            let bytes = inside.as_bytes();
            for (idx, &b) in bytes.iter().enumerate() {
                if b == b'\'' && !in_double {
                    in_single = !in_single;
                } else if b == b'"' && !in_single {
                    in_double = !in_double;
                } else if !in_single && !in_double {
                    if b == b'(' || b == b'[' {
                        depth += 1;
                    } else if b == b')' || b == b']' {
                        if depth > 0 { depth -= 1; }
                    } else if depth == 0 && b == b',' {
                        first_arg_end = idx;
                        break;
                    }
                }
            }
            return inside[..first_arg_end].trim().to_string();
        }
    }
    s.to_string()
}

fn is_template_source(source: &str) -> bool {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = 0;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        if bytes[i..].starts_with(b"<?=") {
            return true;
        }

        if bytes[i..].starts_with(b"<?php") {
            let after = i + 5;
            if let Some(tag_end) = source[after..].find("?>") {
                let inside = source[after..after + tag_end].trim();
                if inside.ends_with(':')
                    || inside.starts_with("endif")
                    || inside.starts_with("endforeach")
                    || inside.starts_with("endfor")
                    || inside.starts_with("endwhile")
                    || inside.starts_with("elseif")
                    || inside.starts_with("else if")
                    || inside == "else:"
                    || inside.starts_with("} elseif")
                    || inside.starts_with("} else if")
                    || inside.starts_with("} else")
                {
                    return true;
                }
            }
        }

        i += 1;
    }

    false
}

pub fn compute_target_template_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s.ends_with(".blade.php") {
        PathBuf::from(format!("{}.rade.rhp", &s[..s.len() - ".blade.php".len()]))
    } else if s.ends_with(".blade.rhp") {
        PathBuf::from(format!("{}.rade.rhp", &s[..s.len() - ".blade.rhp".len()]))
    } else {
        path.with_extension("rade.rhp")
    }
}

pub fn has_top_level_type_declaration(source: &str) -> bool {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = 0;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        let prev_ok = i == 0
            || (!bytes[i - 1].is_ascii_alphanumeric()
                && bytes[i - 1] != b'_'
                && bytes[i - 1] != b':'
                && bytes[i - 1] != b'>');
        if prev_ok {
            for (kw, len) in [
                (b"class".as_slice(), 5),
                (b"interface".as_slice(), 9),
                (b"trait".as_slice(), 5),
                (b"enum".as_slice(), 4),
                (b"namespace".as_slice(), 9),
            ] {
                if bytes[i..].starts_with(kw)
                    && (i + len == n || !bytes[i + len].is_ascii_alphanumeric() && bytes[i + len] != b'_')
                {
                    if kw == b"class" {
                        let mut back = i;
                        while back > 0
                            && (bytes[back - 1] == b' '
                                || bytes[back - 1] == b'\t'
                                || bytes[back - 1] == b'\r'
                                || bytes[back - 1] == b'\n')
                        {
                            back -= 1;
                        }
                        if back >= 3
                            && &bytes[back - 3..back] == b"new"
                            && (back == 3
                                || !bytes[back - 4].is_ascii_alphanumeric() && bytes[back - 4] != b'_')
                        {
                            continue;
                        }
                    }
                    let mut p = i + len;
                    while p < n
                        && (bytes[p] == b' '
                            || bytes[p] == b'\t'
                            || bytes[p] == b'\r'
                            || bytes[p] == b'\n')
                    {
                        p += 1;
                    }
                    if p < n && (bytes[p].is_ascii_alphabetic() || bytes[p] == b'_' || bytes[p] == b'\\') {
                        return true;
                    }
                }
            }
        }

        i += 1;
    }

    false
}

fn is_common_html_tag(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "html" | "head" | "body" | "title" | "meta" | "link" | "style" | "script"
            | "div" | "span" | "p" | "a" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            | "ul" | "ol" | "li" | "dl" | "dt" | "dd"
            | "table" | "thead" | "tbody" | "tfoot" | "tr" | "th" | "td"
            | "form" | "input" | "button" | "select" | "option" | "textarea" | "label"
            | "header" | "footer" | "nav" | "section" | "article" | "aside" | "main"
            | "img" | "svg" | "path" | "canvas" | "video" | "audio" | "iframe" | "picture" | "source"
            | "i" | "b" | "strong" | "em" | "small" | "br" | "hr" | "pre" | "code"
            | "blockquote" | "figure" | "figcaption" | "details" | "summary" | "dialog"
    )
}

pub fn contains_html_markup(s: &str) -> bool {
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0;

    while i < n {
        if bytes[i] == b'<' && i + 1 < n {
            let next = bytes[i + 1];
            // 1. <!DOCTYPE ... or <!-- ... --> or <![CDATA[ ...
            if next == b'!' {
                if i + 9 <= n && s[i..i + 9].eq_ignore_ascii_case("<!doctype") {
                    return true;
                }
                if bytes[i..].starts_with(b"<!--") {
                    return true;
                }
            }
            // 2. Closing tag: </tag>
            if next == b'/' && i + 2 < n && bytes[i + 2].is_ascii_alphabetic() {
                let mut p = i + 3;
                while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'-' || bytes[p] == b'_' || bytes[p] == b':') {
                    p += 1;
                }
                while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                    p += 1;
                }
                if p < n && bytes[p] == b'>' {
                    return true;
                }
            }
            // 3. Opening or self-closing tag: <tag ...>
            if next.is_ascii_alphabetic() {
                let mut p = i + 2;
                while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'-' || bytes[p] == b'_' || bytes[p] == b':') {
                    p += 1;
                }
                let tag_name = &s[i + 1..p];
                if is_common_html_tag(tag_name) {
                    return true;
                }
                let next_after_name = bytes.get(p).copied();
                if matches!(next_after_name, Some(b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>')) {
                    let mut closed = false;
                    while p < n {
                        let b = bytes[p];
                        if b == b'>' {
                            let prev = bytes.get(p.wrapping_sub(1)).copied();
                            if p > 0 && !matches!(prev, Some(b'-' | b'=')) {
                                closed = true;
                            }
                            break;
                        }
                        if matches!(b, b';' | b'{' | b'}' | b'\n') {
                            break;
                        }
                        p += 1;
                    }
                    if closed {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }

    false
}

pub fn starts_with_html_tag(s: &str) -> bool {
    let trimmed = s.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype") || lower.starts_with("<html") || lower.starts_with("<!--") {
        return true;
    }
    if trimmed.starts_with('<') && trimmed.len() > 2 {
        let next = trimmed.as_bytes()[1];
        if next.is_ascii_alphabetic() {
            return true;
        }
    }
    false
}

pub fn ends_with_html_closing_tag(s: &str) -> bool {
    let trimmed = s.trim_end();
    if !trimmed.ends_with('>') {
        return false;
    }
    if let Some(pos) = trimmed.rfind("</") {
        let inside = trimmed[pos + 2..trimmed.len() - 1].trim();
        return !inside.is_empty()
            && inside
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':');
    }
    false
}

fn strip_shebang(s: &str) -> &str {
    let trimmed = s.trim_start();
    if trimmed.starts_with("#!") {
        if let Some(pos) = trimmed.find('\n') {
            return trimmed[pos + 1..].trim();
        }
        return "";
    }
    trimmed
}

fn find_php_blocks(source: &str) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < n {
        if bytes[i..].starts_with(b"<?") {
            let (is_php, tag_len) = if bytes[i..].starts_with(b"<?=") {
                (true, 3)
            } else if bytes[i..].starts_with(b"<?php") {
                let after = i + 5;
                if after == n || bytes[after].is_ascii_whitespace() || bytes[after..].starts_with(b"?>") {
                    (true, 5)
                } else {
                    (false, 0)
                }
            } else {
                (false, 0)
            };

            if is_php {
                let tag_start = i;
                let mut p = i + tag_len;
                let mut in_single = false;
                let mut in_double = false;
                let mut close_tag = None;

                while p < n {
                    let b = bytes[p];
                    if b == b'\\' && (in_single || in_double) && p + 1 < n {
                        p += 2;
                        continue;
                    }
                    if b == b'\'' && !in_double {
                        in_single = !in_single;
                    } else if b == b'"' && !in_single {
                        in_double = !in_double;
                    } else if !in_single && !in_double && bytes[p..].starts_with(b"?>") {
                        close_tag = Some(p + 2);
                        break;
                    }
                    p += 1;
                }

                let tag_end = close_tag.unwrap_or(n);
                blocks.push((tag_start, tag_end));
                i = tag_end;
                continue;
            }
        }
        i += 1;
    }

    blocks
}

/// Determines whether a PHP source file is an HTML view template that should
/// be migrated to `.rade.rhp`.
pub fn is_php_view_template(source: &str, file_name: &str) -> bool {
    let lower_name = file_name.to_ascii_lowercase();
    if lower_name.ends_with(".phtml")
        || lower_name.ends_with(".blade.php")
        || lower_name.ends_with(".blade.rhp")
        || lower_name.ends_with(".rade.rhp")
        || lower_name.ends_with(".rade")
    {
        return true;
    }

    if !lower_name.is_empty() && !lower_name.ends_with(".php") && !lower_name.ends_with(".rhp") {
        return false;
    }

    let trimmed = source.trim();
    if trimmed.is_empty() {
        return false;
    }

    // Top-level class, interface, trait, enum, or namespace definitions indicate a code module, not a view
    if has_top_level_type_declaration(source) {
        return false;
    }

    // Check if full document starts with <!DOCTYPE/<html> and ends with </html>
    let starts_html = starts_with_html_tag(trimmed);
    let ends_html = ends_with_html_closing_tag(trimmed);
    if starts_html && ends_html {
        return true;
    }

    // If it contains template tags (<@, <@!, <@?, <@--) and HTML markup
    if trimmed.contains("<@") && contains_html_markup(trimmed) {
        return true;
    }

    // Check if path is in template/views directory and contains HTML markup
    let in_view_dir = lower_name.contains("/template/")
        || lower_name.contains("/templates/")
        || lower_name.contains("/views/")
        || lower_name.contains("/content/")
        || lower_name.contains("/partials/")
        || lower_name.contains("/layouts/")
        || lower_name.starts_with("template/")
        || lower_name.starts_with("templates/")
        || lower_name.starts_with("views/")
        || lower_name.starts_with("content/");
    if in_view_dir && contains_html_markup(trimmed) {
        return true;
    }

    let blocks = find_php_blocks(source);

    // Case 1: 0 PHP tags -> pure static HTML file (ignore C-style /* ... */ docblocks/comments)
    if blocks.is_empty() {
        let mut without_block_comments = String::with_capacity(trimmed.len());
        let mut rest = trimmed;
        while let Some(start) = rest.find("/*") {
            without_block_comments.push_str(&rest[..start]);
            if let Some(end) = rest[start + 2..].find("*/") {
                rest = &rest[start + 2 + end + 2..];
            } else {
                rest = "";
                break;
            }
        }
        without_block_comments.push_str(rest);
        return contains_html_markup(without_block_comments.trim());
    }

    // Case 2: Multiple PHP tags (interspersed with template markup or short echo)
    if blocks.len() >= 2 {
        let mut outside = String::new();
        let mut prev_end = 0;
        for (start, end) in &blocks {
            if *start > prev_end {
                outside.push_str(&source[prev_end..*start]);
            }
            prev_end = *end;
        }
        if prev_end < source.len() {
            outside.push_str(&source[prev_end..]);
        }
        let outside_trimmed = outside.trim();
        if !outside_trimmed.is_empty() {
            return contains_html_markup(outside_trimmed) || !outside_trimmed.chars().all(|c| c.is_whitespace());
        }
        return false;
    }

    // Case 3: Exactly 1 PHP tag -> must not span the whole file from start to end
    let (block_start, block_end) = blocks[0];
    let before = &source[..block_start];
    let after = &source[block_end..];

    let before_trimmed = strip_shebang(before.trim());
    let after_trimmed = after.trim();

    // If both before and after are empty (or only whitespace/shebang), it's a single start-to-end script
    if before_trimmed.is_empty() && after_trimmed.is_empty() {
        return false;
    }

    // If HTML markup exists outside this single block
    if !before_trimmed.is_empty() && contains_html_markup(before_trimmed) {
        return true;
    }
    if !after_trimmed.is_empty() && contains_html_markup(after_trimmed) {
        return true;
    }

    if starts_with_html_tag(before_trimmed) || ends_with_html_closing_tag(after_trimmed) {
        return true;
    }

    false
}

pub fn is_template_file_or_source(source: &str, file_path: &str) -> bool {
    let p_lower = file_path.to_ascii_lowercase();
    if p_lower.ends_with(".phtml")
        || p_lower.ends_with(".blade.php")
        || p_lower.ends_with(".blade.rhp")
        || p_lower.ends_with(".rade.rhp")
        || p_lower.ends_with(".rade")
    {
        return true;
    }
    if is_php_view_template(source, file_path) {
        return true;
    }
    is_template_source(source)
}

pub fn transpile_php_template_to_rade(source: &str) -> (String, usize) {
    transpile_php_template_to_rade_with_file(source, "")
}

pub fn transpile_php_template_to_rade_with_file(source: &str, file_path: &str) -> (String, usize) {
    if !is_template_file_or_source(source, file_path) {
        return (source.to_string(), 0);
    }

    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut block_stack: Vec<&'static str> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    while i < n {
        // Match <?= ... ?> short echo tag
        if bytes[i..].starts_with(b"<?=") {
            let tag_start = i;
            let after_open = i + 3;
            let mut p = after_open;
            let mut in_single = false;
            let mut in_double = false;
            let mut close_tag = None;

            while p < n {
                let b = bytes[p];
                if b == b'\'' && !in_double {
                    in_single = !in_single;
                } else if b == b'"' && !in_single {
                    in_double = !in_double;
                } else if !in_single && !in_double && bytes[p..].starts_with(b"?>") {
                    close_tag = Some(p);
                    break;
                }
                p += 1;
            }

            if let Some(tag_end) = close_tag {
                let inner = &source[after_open..tag_end];
                let expr = extract_escaped_expr(inner);
                edits.push(TextEdit {
                    start: tag_start,
                    end: tag_end + 2,
                    replacement: format!("<@ {} @>", expr.trim()),
                });
                count += 1;
                i = tag_end + 2;
                continue;
            }
        }

        // Match <?php ... ?> tags
        if bytes[i..].starts_with(b"<?php") {
            let tag_start = i;
            let after_open = i + 5;
            let mut p = after_open;
            let mut in_single = false;
            let mut in_double = false;
            let mut close_tag = None;

            while p < n {
                let b = bytes[p];
                if b == b'\'' && !in_double {
                    in_single = !in_single;
                } else if b == b'"' && !in_single {
                    in_double = !in_double;
                } else if !in_single && !in_double && bytes[p..].starts_with(b"?>") {
                    close_tag = Some(p);
                    break;
                }
                p += 1;
            }

            if let Some(tag_end) = close_tag {
                let inner = source[after_open..tag_end].trim();

                // 1) Comments: <?php /* ... */ ?> or <?php // ... ?>
                if (inner.starts_with("/*") && inner.ends_with("*/")) || inner.starts_with("//") {
                    let comment_text = if inner.starts_with("/*") && inner.ends_with("*/") {
                        inner[2..inner.len() - 2].trim()
                    } else {
                        inner[2..].trim()
                    };
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement: format!("<@-- {} @>", comment_text),
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }

                // 2) echo in template: <?php echo ...; ?>
                if inner.starts_with("echo") && (inner.len() == 4 || inner.as_bytes()[4].is_ascii_whitespace() || inner.as_bytes()[4] == b'(') {
                    let rest = inner[4..].trim();
                    let expr = extract_escaped_expr(rest);
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement: format!("<@ {} @>", expr.trim()),
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }

                // 3) Control flow: if
                if inner.starts_with("if") && (inner.len() == 2 || inner.as_bytes()[2] == b' ' || inner.as_bytes()[2] == b'(') {
                    let rest = inner[2..].trim();
                    if (rest.starts_with('(') && rest.ends_with(':')) || (rest.starts_with('(') && rest.ends_with('{')) {
                        let cond = rest[..rest.len() - 1].trim();
                        block_stack.push("if");
                        edits.push(TextEdit {
                            start: tag_start,
                            end: tag_end + 2,
                            replacement: format!("@if {}", cond),
                        });
                        count += 1;
                        i = tag_end + 2;
                        continue;
                    }
                }

                // 4) Control flow: elseif / else if
                if inner.starts_with("elseif") || inner.starts_with("} elseif") || inner.starts_with("} else if") || inner.starts_with("else if") {
                    let prefix_len = if inner.starts_with("} elseif") {
                        8
                    } else if inner.starts_with("} else if") {
                        9
                    } else if inner.starts_with("else if") {
                        7
                    } else {
                        6
                    };
                    let rest = inner[prefix_len..].trim();
                    if (rest.starts_with('(') && rest.ends_with(':')) || (rest.starts_with('(') && rest.ends_with('{')) {
                        let cond = rest[..rest.len() - 1].trim();
                        edits.push(TextEdit {
                            start: tag_start,
                            end: tag_end + 2,
                            replacement: format!("@elseif {}", cond),
                        });
                        count += 1;
                        i = tag_end + 2;
                        continue;
                    }
                }

                // 5) Control flow: else
                if inner == "else:" || inner == "else :" || inner == "} else {" || inner == "} else" || inner == "else {" {
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement: "@else".to_string(),
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }

                // 6) Control flow: endif
                if inner == "endif;" || inner == "endif ;" || inner == "endif:" || inner == "endif" {
                    let _ = block_stack.pop();
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement: "@endif".to_string(),
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }

                // 7) Control flow: foreach
                if inner.starts_with("foreach") && (inner.len() == 7 || inner.as_bytes()[7] == b' ' || inner.as_bytes()[7] == b'(') {
                    let rest = inner[7..].trim();
                    if (rest.starts_with('(') && rest.ends_with(':')) || (rest.starts_with('(') && rest.ends_with('{')) {
                        let cond = rest[..rest.len() - 1].trim();
                        block_stack.push("foreach");
                        edits.push(TextEdit {
                            start: tag_start,
                            end: tag_end + 2,
                            replacement: format!("@foreach {}", cond),
                        });
                        count += 1;
                        i = tag_end + 2;
                        continue;
                    }
                }

                // 8) Control flow: endforeach
                if inner == "endforeach;" || inner == "endforeach ;" || inner == "endforeach:" || inner == "endforeach" {
                    let _ = block_stack.pop();
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement: "@endforeach".to_string(),
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }

                // 9) Control flow: for
                if inner.starts_with("for") && (inner.len() == 3 || inner.as_bytes()[3] == b' ' || inner.as_bytes()[3] == b'(') {
                    let rest = inner[3..].trim();
                    if (rest.starts_with('(') && rest.ends_with(':')) || (rest.starts_with('(') && rest.ends_with('{')) {
                        let cond = rest[..rest.len() - 1].trim();
                        block_stack.push("for");
                        edits.push(TextEdit {
                            start: tag_start,
                            end: tag_end + 2,
                            replacement: format!("@for {}", cond),
                        });
                        count += 1;
                        i = tag_end + 2;
                        continue;
                    }
                }

                // 10) Control flow: endfor
                if inner == "endfor;" || inner == "endfor ;" || inner == "endfor:" || inner == "endfor" {
                    let _ = block_stack.pop();
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement: "@endfor".to_string(),
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }

                // 11) Control flow: while
                if inner.starts_with("while") && (inner.len() == 5 || inner.as_bytes()[5] == b' ' || inner.as_bytes()[5] == b'(') {
                    let rest = inner[5..].trim();
                    if (rest.starts_with('(') && rest.ends_with(':')) || (rest.starts_with('(') && rest.ends_with('{')) {
                        let cond = rest[..rest.len() - 1].trim();
                        block_stack.push("while");
                        edits.push(TextEdit {
                            start: tag_start,
                            end: tag_end + 2,
                            replacement: format!("@while {}", cond),
                        });
                        count += 1;
                        i = tag_end + 2;
                        continue;
                    }
                }

                // 12) Control flow: endwhile
                if inner == "endwhile;" || inner == "endwhile ;" || inner == "endwhile:" || inner == "endwhile" {
                    let _ = block_stack.pop();
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement: "@endwhile".to_string(),
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }

                // 13) Braced closing: } or };
                if inner == "}" || inner == "};" {
                    let closing = match block_stack.pop() {
                        Some("foreach") => "@endforeach",
                        Some("for") => "@endfor",
                        Some("while") => "@endwhile",
                        _ => "@endif",
                    };
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement: closing.to_string(),
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }

                // 14) includes in template: include, require, include_once, require_once
                let is_inc = inner.starts_with("include")
                    || inner.starts_with("require")
                    || inner.starts_with("include_once")
                    || inner.starts_with("require_once");
                if is_inc {
                    if let Some(path) = extract_string_literal(inner) {
                        let view_name = sanitize_view_name(&path);
                        edits.push(TextEdit {
                            start: tag_start,
                            end: tag_end + 2,
                            replacement: format!("@include('{}')", view_name),
                        });
                        count += 1;
                        i = tag_end + 2;
                        continue;
                    }
                }

                // 15) Arbitrary PHP code block in template: wrap in <@? ... @>
                if is_template_file_or_source(source, file_path) && !inner.is_empty() {
                    let replacement = if inner.contains('\n') {
                        format!("<@?\n{}\n@>", inner)
                    } else {
                        format!("<@? {} @>", inner)
                    };
                    edits.push(TextEdit {
                        start: tag_start,
                        end: tag_end + 2,
                        replacement,
                    });
                    count += 1;
                    i = tag_end + 2;
                    continue;
                }
            }
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

fn extract_string_literal(s: &str) -> Option<String> {
    extract_all_string_literals(s).into_iter().next()
}

fn extract_all_string_literals(s: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut literals = Vec::new();
    let mut i = 0;
    while i < n {
        let q = bytes[i];
        if q == b'\'' || q == b'"' {
            let start = i + 1;
            let mut j = start;
            while j < n {
                if bytes[j] == b'\\' && j + 1 < n {
                    j += 2;
                    continue;
                }
                if bytes[j] == q {
                    literals.push(s[start..j].to_string());
                    i = j + 1;
                    break;
                }
                j += 1;
            }
            if j >= n {
                break;
            }
        } else {
            i += 1;
        }
    }
    literals
}

fn is_view_path_string(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    let basename = Path::new(trimmed).file_name().and_then(|f| f.to_str()).unwrap_or("");
    let basename_lower = basename.to_ascii_lowercase();
    let is_common_view_file = matches!(
        basename_lower.as_str(),
        "header.php"
            | "footer.php"
            | "navbar.php"
            | "sidebar.php"
            | "nav.php"
            | "layout.php"
            | "menu.php"
            | "template.php"
    );

    let is_view_dir = lower.contains("views/")
        || lower.contains("/views/")
        || lower.contains("templates/")
        || lower.contains("/templates/")
        || lower.contains("partials/")
        || lower.contains("/partials/")
        || lower.contains("components/")
        || lower.contains("/components/")
        || lower.contains("layouts/")
        || lower.contains("/layouts/")
        || lower.contains("pages/")
        || lower.contains("/pages/");

    let is_php_view = lower.ends_with(".php")
        && (is_common_view_file
            || (is_view_dir && !basename.chars().next().map_or(false, |c| c.is_ascii_uppercase())));

    lower.ends_with(".phtml")
        || lower.ends_with(".rade.rhp")
        || lower.ends_with(".blade.php")
        || lower.ends_with(".blade.rhp")
        || lower.ends_with(".rade")
        || lower.ends_with(".html")
        || is_php_view
}

fn has_dynamic_include_expr(expr: &str) -> bool {
    let mask = build_code_mask(expr);
    let bytes = expr.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }
        if bytes[i] == b'$' {
            return true;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &expr[start..i];
            let mut j = i;
            while j < n && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j < n && bytes[j] == b'(' {
                if !ident.eq_ignore_ascii_case("dirname") {
                    return true;
                }
            }
            continue;
        }
        i += 1;
    }
    false
}

fn strip_include_keyword_and_parens(stmt: &str) -> &str {
    let trimmed = stmt.trim();
    let after_kw = if trimmed.len() >= 12
        && (trimmed[..12].eq_ignore_ascii_case("require_once")
            || trimmed[..12].eq_ignore_ascii_case("include_once"))
    {
        &trimmed[12..]
    } else if trimmed.len() >= 7
        && (trimmed[..7].eq_ignore_ascii_case("require")
            || trimmed[..7].eq_ignore_ascii_case("include"))
    {
        &trimmed[7..]
    } else {
        trimmed
    };
    let mut expr = after_kw.trim();
    if expr.starts_with('(') && expr.ends_with(')') && is_balanced_parens(&expr[1..expr.len() - 1]) {
        expr = expr[1..expr.len() - 1].trim();
    }
    expr
}

enum ViewIncludeTarget {
    Static(String),
    Dynamic(String),
}

fn classify_view_include_statement(stmt: &str) -> Option<ViewIncludeTarget> {
    let literals = extract_all_string_literals(stmt);
    let view_lit = literals.iter().rev().find(|lit| is_view_path_string(lit.trim()))?;
    let expr = strip_include_keyword_and_parens(stmt);

    if has_dynamic_include_expr(expr) {
        let (migrated_expr, _) = migrate_php_extension_strings(expr, None);
        return Some(ViewIncludeTarget::Dynamic(migrated_expr));
    }

    let trimmed = view_lit.trim();
    let mut clean = trimmed.to_string();
    for ext in [".blade.php", ".rade.rhp", ".blade.rhp", ".phtml", ".rade", ".html", ".php"] {
        if clean.to_ascii_lowercase().ends_with(ext) {
            clean.truncate(clean.len() - ext.len());
            break;
        }
    }

    if clean.starts_with("/../") {
        clean = clean[1..].to_string();
    } else if clean.starts_with('/') {
        clean = format!(".{}", clean);
    } else if !clean.starts_with("./") && !clean.starts_with("../") {
        clean = format!("./{}", clean);
    }

    Some(ViewIncludeTarget::Static(clean))
}

fn sanitize_view_name(path: &str) -> String {
    let mut s = path.trim();
    s = s.trim_start_matches('.').trim_start_matches('/');
    if s.starts_with("resources/views/") {
        s = &s["resources/views/".len()..];
    } else if s.starts_with("views/") {
        s = &s["views/".len()..];
    }
    for ext in [".blade.php", ".rade.rhp", ".blade.rhp", ".php", ".html", ".phtml"] {
        if s.ends_with(ext) {
            s = &s[..s.len() - ext.len()];
            break;
        }
    }
    s.replace('/', ".")
}

pub fn is_view_include_statement(stmt: &str) -> Option<String> {
    match classify_view_include_statement(stmt)? {
        ViewIncludeTarget::Static(s) => Some(s),
        ViewIncludeTarget::Dynamic(expr) => Some(expr),
    }
}

fn parse_echo_expressions(body: &str) -> Option<Vec<String>> {
    let mut exprs = Vec::new();
    for stmt in body.split(';') {
        let trimmed = stmt.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("echo") && (trimmed.len() == 4 || trimmed.as_bytes()[4].is_ascii_whitespace() || trimmed.as_bytes()[4] == b'(') {
            let rest = trimmed[4..].trim();
            let expr = if rest.starts_with('(') && rest.ends_with(')') {
                rest[1..rest.len() - 1].trim()
            } else {
                rest
            };
            if !expr.is_empty() {
                exprs.push(expr.to_string());
            }
        } else if trimmed.starts_with("print") && (trimmed.len() == 5 || trimmed.as_bytes()[5].is_ascii_whitespace() || trimmed.as_bytes()[5] == b'(') {
            let rest = trimmed[5..].trim();
            let expr = if rest.starts_with('(') && rest.ends_with(')') {
                rest[1..rest.len() - 1].trim()
            } else {
                rest
            };
            if !expr.is_empty() {
                exprs.push(expr.to_string());
            }
        } else {
            return None; // Contains non-echo statement
        }
    }
    if exprs.is_empty() {
        None
    } else {
        Some(exprs)
    }
}

// =========================================================================
// Step 0.0003: Migrate Simple Output Buffering (ob_*)
// =========================================================================

pub fn migrate_simple_output_buffering(source: &str) -> (String, usize, Vec<String>) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0;
    let mut warnings = Vec::new();
    let mut i = 0;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        if i > 0 && is_migrate_word_byte(bytes[i - 1]) {
            i += 1;
            continue;
        }

        // Match ob_start
        if i + 8 <= n && bytes[i..i + 8].eq_ignore_ascii_case(b"ob_start") {
            let after_ob = i + 8;
            if after_ob < n && is_migrate_word_byte(bytes[after_ob]) {
                i = after_ob;
                continue;
            }

            // Reject if preceded by ->, ::, $
            let mut b_idx = i;
            while b_idx > 0 && (bytes[b_idx - 1] == b' ' || bytes[b_idx - 1] == b'\t' || bytes[b_idx - 1] == b'\r' || bytes[b_idx - 1] == b'\n') {
                b_idx -= 1;
            }
            if b_idx >= 2 && (&bytes[b_idx - 2..b_idx] == b"::" || &bytes[b_idx - 2..b_idx] == b"->") {
                i = after_ob;
                continue;
            }
            if b_idx >= 1 && bytes[b_idx - 1] == b'$' {
                i = after_ob;
                continue;
            }

            // Find '(' and matching ')'
            let mut p = after_ob;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r' || bytes[p] == b'\n') {
                p += 1;
            }
            if p >= n || bytes[p] != b'(' {
                i = after_ob;
                continue;
            }
            let mut cp = p + 1;
            while cp < n && (bytes[cp] == b' ' || bytes[cp] == b'\t' || bytes[cp] == b'\r' || bytes[cp] == b'\n') {
                cp += 1;
            }
            if cp >= n || bytes[cp] != b')' {
                let line = byte_offset_to_line(source, i);
                warnings.push(format!("Notice: 'ob_start' with callback at line {} requires manual refactoring or AI migration to middleware.", line));
                i = after_ob;
                continue;
            }

            let mut semi = cp + 1;
            while semi < n && (bytes[semi] == b' ' || bytes[semi] == b'\t' || bytes[semi] == b'\r' || bytes[semi] == b'\n') {
                semi += 1;
            }
            if semi >= n || bytes[semi] != b';' {
                i = after_ob;
                continue;
            }
            let ob_start_stmt_end = semi + 1;

            // Scan forward to find matching ob_get_clean() or ob_end_clean()
            let mut scan = ob_start_stmt_end;
            let mut found_match = None;

            while scan < n {
                if !mask[scan] {
                    scan += 1;
                    continue;
                }

                // If another ob_start occurs, nested buffer -> skip
                if scan > 0 && !is_migrate_word_byte(bytes[scan - 1]) && scan + 8 <= n && bytes[scan..scan + 8].eq_ignore_ascii_case(b"ob_start") {
                    let after = scan + 8;
                    if after == n || !is_migrate_word_byte(bytes[after]) {
                        break;
                    }
                }

                // Look for: ob_end_clean()
                if (scan == 0 || !is_migrate_word_byte(bytes[scan - 1])) && scan + 12 <= n && bytes[scan..scan + 12].eq_ignore_ascii_case(b"ob_end_clean") {
                    let after = scan + 12;
                    if after == n || !is_migrate_word_byte(bytes[after]) {
                        let mut end_p = after;
                        while end_p < n && bytes[end_p] != b';' && bytes[end_p] != b'\n' {
                            end_p += 1;
                        }
                        if end_p < n && bytes[end_p] == b';' {
                            found_match = Some((None, scan, end_p + 1, false));
                            break;
                        }
                    }
                }

                // Look for: $var = ob_get_clean()
                if bytes[scan] == b'$' {
                    let var_start = scan;
                    let mut var_end = scan + 1;
                    while var_end < n && (bytes[var_end].is_ascii_alphanumeric() || bytes[var_end] == b'_') {
                        var_end += 1;
                    }
                    let var_name = &source[var_start..var_end];

                    let mut eq_p = var_end;
                    while eq_p < n && (bytes[eq_p] == b' ' || bytes[eq_p] == b'\t' || bytes[eq_p] == b'\r' || bytes[eq_p] == b'\n') {
                        eq_p += 1;
                    }
                    if eq_p < n && bytes[eq_p] == b'=' {
                        let mut rhs = eq_p + 1;
                        while rhs < n && (bytes[rhs] == b' ' || bytes[rhs] == b'\t' || bytes[rhs] == b'\r' || bytes[rhs] == b'\n') {
                            rhs += 1;
                        }
                        if rhs < n && bytes[rhs] == b'\\' { rhs += 1; }
                        if rhs + 12 <= n && bytes[rhs..rhs + 12].eq_ignore_ascii_case(b"ob_get_clean") {
                            let after = rhs + 12;
                            if after == n || !is_migrate_word_byte(bytes[after]) {
                                let mut semi_p = after;
                                while semi_p < n && bytes[semi_p] != b';' && bytes[semi_p] != b'\n' {
                                    semi_p += 1;
                                }
                                if semi_p < n && bytes[semi_p] == b';' {
                                    found_match = Some((Some(var_name.to_string()), var_start, semi_p + 1, true));
                                    break;
                                }
                            }
                        }
                    }
                }

                scan += 1;
            }

            if let Some((target_var, end_stmt_start, end_stmt_end, is_get_clean)) = found_match {
                let inner_body = &source[ob_start_stmt_end..end_stmt_start];
                let trimmed_body = inner_body.trim();

                let line_start = get_line_start(source, i);
                let indent = &source[line_start..i];

                if !is_get_clean {
                    if trimmed_body.is_empty() {
                        let full_end = get_line_end(source, end_stmt_end);
                        edits.push(TextEdit {
                            start: line_start,
                            end: full_end,
                            replacement: String::new(),
                        });
                        count += 1;
                        i = full_end;
                        continue;
                    } else if !trimmed_body.contains("echo") && !trimmed_body.contains("print") {
                        let mut replacement = String::new();
                        replacement.push_str(indent);
                        replacement.push_str(trimmed_body);
                        replacement.push('\n');

                        let full_end = get_line_end(source, end_stmt_end);
                        edits.push(TextEdit {
                            start: line_start,
                            end: full_end,
                            replacement,
                        });
                        count += 1;
                        i = full_end;
                        continue;
                    }
                } else if let Some(var) = target_var {
                    let is_include = trimmed_body.starts_with("include")
                        || trimmed_body.starts_with("require")
                        || trimmed_body.starts_with("include_once")
                        || trimmed_body.starts_with("require_once");

                    if is_include {
                        if let Some(view_path) = extract_string_literal(trimmed_body) {
                            let view_name = sanitize_view_name(&view_path);
                            let replacement = format!("{}{} = View::render('{}');\n", indent, var, view_name);
                            let full_end = get_line_end(source, end_stmt_end);
                            edits.push(TextEdit {
                                start: line_start,
                                end: full_end,
                                replacement,
                            });
                            count += 1;
                            i = full_end;
                            continue;
                        }
                    }

                    if let Some(echo_exprs) = parse_echo_expressions(trimmed_body) {
                        let expr_str = if echo_exprs.len() == 1 {
                            let e = &echo_exprs[0];
                            if e.starts_with('"') || e.starts_with('\'') || e.contains('+') {
                                e.clone()
                            } else {
                                format!("string({})", e)
                            }
                        } else {
                            echo_exprs.join(" + ")
                        };

                        let replacement = format!("{}{} = {};\n", indent, var, expr_str);
                        let full_end = get_line_end(source, end_stmt_end);
                        edits.push(TextEdit {
                            start: line_start,
                            end: full_end,
                            replacement,
                        });
                        count += 1;
                        i = full_end;
                        continue;
                    }
                }
            }

            i = after_ob;
            continue;
        }

        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0, warnings);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count, warnings)
}

// =========================================================================
// Step 0.0006: Strip Legacy include / require Statements
// =========================================================================

// =========================================================================
// Step 0.0006: Replace Legacy include / require with `use` and PSR-4 `namespace`
// =========================================================================

pub fn strip_legacy_includes(source: &str) -> (String, usize) {
    replace_legacy_includes_with_use_and_namespace(source, "")
}

pub fn replace_legacy_includes_with_use_and_namespace(
    source: &str,
    file_path: &str,
) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut raw_stmts: Vec<String> = Vec::new();
    let mut count = 0;
    let mut i = 0;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        if i > 0 && (is_migrate_word_byte(bytes[i - 1]) || bytes[i - 1] == b'@') {
            i += 1;
            continue;
        }

        let mut kw_len = 0;
        let mut is_kw = false;
        if i + 12 <= n
            && (bytes[i..i + 12].eq_ignore_ascii_case(b"require_once")
                || bytes[i..i + 12].eq_ignore_ascii_case(b"include_once"))
        {
            kw_len = 12;
            is_kw = true;
        } else if i + 7 <= n
            && (bytes[i..i + 7].eq_ignore_ascii_case(b"require")
                || bytes[i..i + 7].eq_ignore_ascii_case(b"include"))
        {
            kw_len = 7;
            is_kw = true;
        }

        if !is_kw {
            i += 1;
            continue;
        }

        let after_kw = i + kw_len;
        if after_kw < n && is_migrate_word_byte(bytes[after_kw]) {
            i = after_kw;
            continue;
        }

        // Reject if preceded by ->, ::, or $
        let mut b_idx = i;
        while b_idx > 0
            && (bytes[b_idx - 1] == b' '
                || bytes[b_idx - 1] == b'\t'
                || bytes[b_idx - 1] == b'\r'
                || bytes[b_idx - 1] == b'\n')
        {
            b_idx -= 1;
        }
        if b_idx >= 2 && (&bytes[b_idx - 2..b_idx] == b"::" || &bytes[b_idx - 2..b_idx] == b"->") {
            i = after_kw;
            continue;
        }
        if b_idx >= 1 && bytes[b_idx - 1] == b'$' {
            i = after_kw;
            continue;
        }

        // Standalone statement check (preceded by ;, {, }, <?php, <?, or start of file)
        let is_standalone = if b_idx == 0 {
            true
        } else {
            let prev_ch = bytes[b_idx - 1];
            prev_ch == b';'
                || prev_ch == b'{'
                || prev_ch == b'}'
                || prev_ch == b':'
                || bytes[..b_idx].ends_with(b"<?php")
                || bytes[..b_idx].ends_with(b"<?")
        };

        if !is_standalone {
            i = after_kw;
            continue;
        }

        // Scan forward to statement terminator ';' or '?>'
        let mut cur = after_kw;
        let mut depth = 0;
        let mut found_semi = None;

        while cur < n {
            if mask[cur] {
                if bytes[cur] == b'(' || bytes[cur] == b'[' {
                    depth += 1;
                } else if bytes[cur] == b')' || bytes[cur] == b']' {
                    if depth > 0 {
                        depth -= 1;
                    }
                } else if depth == 0 && bytes[cur] == b';' {
                    found_semi = Some(cur);
                    break;
                } else if depth == 0 && cur + 1 < n && bytes[cur..].starts_with(b"?>") {
                    found_semi = Some(cur);
                    break;
                }
            }
            cur += 1;
        }

        if let Some(semi_pos) = found_semi {
            let after_stmt = if bytes[semi_pos] == b';' {
                semi_pos + 1
            } else {
                semi_pos
            };

            let raw_stmt = &source[i..semi_pos];
            if let Some(view_target) = classify_view_include_statement(raw_stmt) {
                let replacement = match view_target {
                    ViewIncludeTarget::Static(view_path) => format!("View::render('{}');", view_path),
                    ViewIncludeTarget::Dynamic(expr) => format!("View::render({});", expr),
                };
                edits.push(TextEdit {
                    start: i,
                    end: after_stmt,
                    replacement,
                });
                count += 1;
                i = after_stmt;
                continue;
            }

            if has_dynamic_include_expr(strip_include_keyword_and_parens(raw_stmt)) {
                i = after_stmt;
                continue;
            }

            let line_start = get_line_start(source, i);
            let only_ws_before = bytes[line_start..i].iter().all(|&b| b == b' ' || b == b'\t');

            let mut line_end = after_stmt;
            while line_end < n && (bytes[line_end] == b' ' || bytes[line_end] == b'\t') {
                line_end += 1;
            }
            if (line_end + 1 < n && bytes[line_end] == b'/' && bytes[line_end + 1] == b'/')
                || (line_end < n && bytes[line_end] == b'#')
            {
                while line_end < n && bytes[line_end] != b'\n' {
                    line_end += 1;
                }
            }

            let only_ws_after =
                line_end == n || bytes[line_end] == b'\r' || bytes[line_end] == b'\n';

            raw_stmts.push(source[i..semi_pos].to_string());

            if only_ws_before && only_ws_after {
                let mut full_end = line_end;
                if full_end < n && bytes[full_end] == b'\r' {
                    full_end += 1;
                }
                if full_end < n && bytes[full_end] == b'\n' {
                    full_end += 1;
                }

                // If surrounded by blank lines on both sides, consume one of the blank lines
                let prev_is_blank = line_start >= 2
                    && bytes[line_start - 1] == b'\n'
                    && (bytes[line_start - 2] == b'\n'
                        || (line_start >= 3
                            && bytes[line_start - 2] == b'\r'
                            && bytes[line_start - 3] == b'\n'));
                let next_is_blank = full_end < n
                    && (bytes[full_end] == b'\n'
                        || (bytes[full_end] == b'\r'
                            && full_end + 1 < n
                            && bytes[full_end + 1] == b'\n'));
                if prev_is_blank && next_is_blank {
                    if full_end < n && bytes[full_end] == b'\r' {
                        full_end += 1;
                    }
                    if full_end < n && bytes[full_end] == b'\n' {
                        full_end += 1;
                    }
                }

                edits.push(TextEdit {
                    start: line_start,
                    end: full_end,
                    replacement: String::new(),
                });
            } else {
                edits.push(TextEdit {
                    start: i,
                    end: after_stmt,
                    replacement: String::new(),
                });
            }

            count += 1;
            i = after_stmt;
            continue;
        }

        i = after_kw;
    }

    // Step A: Strip the include statements from source
    let mut stripped_source = source.to_string();
    if !edits.is_empty() {
        edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
        for edit in edits {
            stripped_source.replace_range(edit.start..edit.end, &edit.replacement);
        }
    }

    let path_obj = Path::new(file_path);
    let (project_root, psr4_mappings) = find_project_root_and_psr4(path_obj);

    // Step B: Determine current file's namespace
    let new_mask = build_code_mask(&stripped_source);
    let existing_ns_info = find_existing_namespace(&stripped_source, &new_mask);
    let mut current_ns = existing_ns_info.as_ref().map(|(ns, _, _)| ns.clone());
    let mut need_namespace_decl = None;

    if current_ns.is_none() && !file_path.is_empty() {
        let has_decls = has_class_or_function_declaration(&stripped_source, &new_mask);
        let has_meaningful_code = has_decls || !raw_stmts.is_empty();
        if has_meaningful_code {
            if let Some(inferred_ns) =
                resolve_file_psr4_namespace(path_obj, &project_root, &psr4_mappings)
            {
                current_ns = Some(inferred_ns.clone());
                need_namespace_decl = Some(inferred_ns);
            }
        }
    }

    // Step C: Scan declared classes & existing use statements in current file
    let declared_classes = scan_declared_classes(&stripped_source, &new_mask);
    let (existing_uses, mut imported_short_names) =
        scan_existing_uses(&stripped_source, &new_mask);

    // Step D: Resolve targets from raw_stmts
    let cur_file_dir = if path_obj.is_file() {
        path_obj.parent().unwrap_or(Path::new(""))
    } else if !file_path.is_empty() {
        path_obj.parent().unwrap_or(Path::new(""))
    } else {
        Path::new("")
    };

    let mut new_uses = Vec::new();

    for raw_stmt in &raw_stmts {
        if let Some(raw_path) = extract_path_from_include_statement(raw_stmt) {
            if let Some(target) =
                resolve_target_class_info(&raw_path, cur_file_dir, &project_root, &psr4_mappings)
            {
                // If in same namespace, class is already in scope (PSR-4)
                if current_ns.as_deref() == Some(&target.namespace) {
                    continue;
                }

                // Check collision
                let collides_with_declared = declared_classes.contains(&target.class_name);
                let collides_with_import = imported_short_names
                    .get(&target.class_name)
                    .map_or(false, |existing_fqcn| existing_fqcn != &target.fqcn);

                let use_stmt = if collides_with_declared || collides_with_import {
                    let alias = generate_alias_for_class(&target.namespace, &target.class_name);
                    imported_short_names.insert(alias.clone(), target.fqcn.clone());
                    format!("use {} as {};", target.fqcn, alias)
                } else {
                    imported_short_names.insert(target.class_name.clone(), target.fqcn.clone());
                    format!("use {};", target.fqcn)
                };

                if !existing_uses.contains(&use_stmt) && !new_uses.contains(&use_stmt) {
                    new_uses.push(use_stmt);
                }
            }
        }
    }

    // If nothing to add (no namespace to insert, no new use statements), return
    if need_namespace_decl.is_none() && new_uses.is_empty() {
        return (stripped_source, count);
    }

    new_uses.sort();

    // Step E: Insert namespace and use statements
    let mut final_result = stripped_source;

    if let Some(ns) = need_namespace_decl {
        // Insert `namespace <ns>;\n\n` and any new use statements
        let mut header = format!("namespace {};\n\n", ns);
        if !new_uses.is_empty() {
            for u in &new_uses {
                header.push_str(u);
                header.push('\n');
            }
            header.push('\n');
        }

        let insert_idx = find_top_level_code_start(&final_result);
        let body = final_result[insert_idx..].trim_start_matches(|c| c == '\r' || c == '\n');
        final_result = format!("{}{}{}", &final_result[..insert_idx], header, body);
    } else if !new_uses.is_empty() {
        let mut use_block = String::new();
        for u in &new_uses {
            use_block.push_str(u);
            use_block.push('\n');
        }

        let cur_mask = build_code_mask(&final_result);
        if let Some((_, _, actual_ns_end)) = find_existing_namespace(&final_result, &cur_mask) {
            let mut check_idx = actual_ns_end;
            while check_idx < final_result.len()
                && (final_result.as_bytes()[check_idx] == b' '
                    || final_result.as_bytes()[check_idx] == b'\t'
                    || final_result.as_bytes()[check_idx] == b'\r'
                    || final_result.as_bytes()[check_idx] == b'\n')
            {
                check_idx += 1;
            }

            if check_idx + 4 <= final_result.len()
                && final_result[check_idx..check_idx + 4].eq_ignore_ascii_case("use ")
            {
                final_result.insert_str(check_idx, &use_block);
            } else {
                let body = final_result[actual_ns_end..].trim_start_matches(|c| c == '\r' || c == '\n');
                final_result = format!("{}\n{}\n{}", &final_result[..actual_ns_end], use_block, body);
            }
        } else {
            // Root file without namespace
            let insert_idx = find_top_level_code_start(&final_result);
            let body = final_result[insert_idx..].trim_start_matches(|c| c == '\r' || c == '\n');
            final_result = format!("{}{}\n{}", &final_result[..insert_idx], use_block, body);
        }
    }

    (final_result, count)
}

/// Find project root containing `rhp.toml` (or `composer.json`), and extract PSR-4 mappings.
pub fn find_project_root_and_psr4(start_path: &Path) -> (PathBuf, Vec<(String, String)>) {
    let is_file_path = start_path.is_file() || start_path.extension().is_some();
    let start_dir = if is_file_path {
        start_path.parent().unwrap_or(Path::new("."))
    } else {
        start_path
    };

    let mut curr = Some(start_dir.to_path_buf());

    while let Some(dir) = curr {
        let rhp_toml = dir.join("rhp.toml");
        let rpm_toml = dir.join("rpm.toml");
        let manifest_path = if rhp_toml.exists() {
            Some(rhp_toml)
        } else if rpm_toml.exists() {
            Some(rpm_toml)
        } else {
            None
        };

        if let Some(mp) = manifest_path {
            if let Ok(manifest) = Manifest::load_from_file(&mp) {
                let effective = manifest.effective_autoload();
                let mut mappings: Vec<(String, String)> =
                    effective.psr4.into_iter().collect();
                if mappings.is_empty() {
                    mappings = vec![
                        ("App\\".to_string(), "app/".to_string()),
                        ("Database\\Factories\\".to_string(), "database/factories/".to_string()),
                        ("Database\\Seeders\\".to_string(), "database/seeders/".to_string()),
                        ("Tests\\".to_string(), "tests/".to_string()),
                    ];
                }
                return (dir, mappings);
            }
        }

        // Also check composer.json for PSR-4 autoloading
        let composer_json = dir.join("composer.json");
        if composer_json.exists() {
            if let Ok(content) = fs::read_to_string(&composer_json) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let Some(psr4) = val
                        .get("autoload")
                        .and_then(|a| a.get("psr-4"))
                        .and_then(|p| p.as_object())
                    {
                        let mut mappings = Vec::new();
                        for (k, v) in psr4 {
                            if let Some(dir_str) = v.as_str() {
                                mappings.push((k.clone(), dir_str.to_string()));
                            }
                        }
                        if !mappings.is_empty() {
                            return (dir, mappings);
                        }
                    }
                }
            }
        }

        if dir.as_os_str().is_empty() || dir == Path::new(".") {
            break;
        }

        curr = dir.parent().map(|p| p.to_path_buf());
    }

    // Default fallback if no manifest found
    let fallback_root = if start_path.is_relative() {
        PathBuf::from(".")
    } else {
        start_dir.to_path_buf()
    };

    (
        fallback_root,
        vec![
            ("App\\".to_string(), "app/".to_string()),
            ("Database\\Factories\\".to_string(), "database/factories/".to_string()),
            ("Database\\Seeders\\".to_string(), "database/seeders/".to_string()),
            ("Tests\\".to_string(), "tests/".to_string()),
        ],
    )
}

/// Resolve PSR-4 namespace for a file given project root and mappings.
pub fn resolve_file_psr4_namespace(
    file_path: &Path,
    project_root: &Path,
    psr4_mappings: &[(String, String)],
) -> Option<String> {
    let rel_path = if let Ok(stripped) = file_path.strip_prefix(project_root) {
        stripped
    } else {
        file_path
    };

    let parent_dir = rel_path.parent()?;
    let parent_str = parent_dir.to_str()?.replace('\\', "/");
    let trimmed_parent = parent_str.trim_matches('/');
    if trimmed_parent.is_empty() || trimmed_parent == "." {
        return None;
    }

    // Match against PSR-4 prefixes
    for (ns_prefix, dir_prefix) in psr4_mappings {
        let clean_dir = dir_prefix.trim_matches('/').replace('\\', "/");
        let clean_ns = ns_prefix.trim_end_matches('\\');

        if trimmed_parent == clean_dir {
            return Some(clean_ns.to_string());
        }

        let prefix_with_slash = format!("{}/", clean_dir);
        if trimmed_parent.starts_with(&prefix_with_slash) {
            let remainder = &trimmed_parent[prefix_with_slash.len()..];
            let sub_segments: Vec<&str> = remainder.split('/').filter(|s| !s.is_empty()).collect();
            let mut ns = clean_ns.to_string();
            for seg in sub_segments {
                ns.push('\\');
                ns.push_str(seg);
            }
            return Some(ns);
        }
    }

    // If no PSR-4 mapping matched, derive namespace from relative path segments (PascalCase)
    let segments: Vec<String> = trimmed_parent
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .map(to_pascal_case)
        .collect();

    if segments.is_empty() {
        None
    } else {
        Some(segments.join("\\"))
    }
}

pub fn to_pascal_case(s: &str) -> String {
    let mut result = String::new();
    let mut capitalize_next = true;
    for c in s.chars() {
        if c == '_' || c == '-' {
            capitalize_next = true;
        } else if capitalize_next {
            result.extend(c.to_uppercase());
            capitalize_next = false;
        } else {
            result.push(c);
        }
    }
    result
}

pub fn extract_path_from_include_statement(stmt: &str) -> Option<String> {
    let bytes = stmt.as_bytes();
    let n = bytes.len();
    let mut parts = Vec::new();
    let mut i = 0;

    while i < n {
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let quote = bytes[i];
            let start = i + 1;
            let mut end = start;
            while end < n && bytes[end] != quote {
                if bytes[end] == b'\\' && end + 1 < n {
                    end += 2;
                } else {
                    end += 1;
                }
            }
            if end < n {
                parts.push(&stmt[start..end]);
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(""))
    }
}

#[derive(Debug, Clone)]
struct TargetClassInfo {
    pub fqcn: String,
    pub namespace: String,
    pub class_name: String,
}

fn resolve_target_class_info(
    raw_path: &str,
    cur_file_dir: &Path,
    project_root: &Path,
    psr4_mappings: &[(String, String)],
) -> Option<TargetClassInfo> {
    if raw_path.contains("vendor/autoload")
        || raw_path.ends_with("autoload.php")
        || raw_path.ends_with("autoload.rhp")
    {
        return None;
    }

    let clean_path = raw_path
        .trim()
        .trim_matches(|c| c == '\'' || c == '"')
        .replace('\\', "/");
    let trimmed = clean_path.trim_start_matches("./").trim_start_matches('/');

    let without_ext = if let Some(stripped) = trimmed.strip_suffix(".php") {
        stripped
    } else if let Some(stripped) = trimmed.strip_suffix(".rhp") {
        stripped
    } else {
        trimmed
    };

    let segments: Vec<&str> = without_ext.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }

    let raw_class_candidate = *segments.last().unwrap();
    if raw_class_candidate == ".." || raw_class_candidate == "." {
        return None;
    }

    let normalized_cur = normalize_path(cur_file_dir);
    let target_path_relative = normalized_cur.join(trimmed);
    let normalized_target = normalize_path(&target_path_relative);

    let candidate_paths = [
        normalized_target.clone(),
        normalize_path(&project_root.join(trimmed)),
        normalize_path(&project_root.join("app").join(trimmed)),
        normalize_path(&project_root.join("src").join(trimmed)),
    ];

    let mut found_file = None;
    for cp in &candidate_paths {
        if cp.is_file() {
            found_file = Some(cp.clone());
            break;
        }
    }

    let mut declared_class = None;
    let mut declared_ns = None;

    if let Some(ref fp) = found_file {
        if let Ok(content) = fs::read_to_string(fp) {
            let mask = build_code_mask(&content);
            if let Some((ns, _, _)) = find_existing_namespace(&content, &mask) {
                declared_ns = Some(ns);
            }
            let classes = scan_declared_classes(&content, &mask);
            if !classes.is_empty() {
                if classes.contains(raw_class_candidate) {
                    declared_class = Some(raw_class_candidate.to_string());
                } else {
                    declared_class = classes.into_iter().next();
                }
            }
        }
    }

    if found_file.is_some()
        && declared_class.is_none()
        && raw_class_candidate
            .chars()
            .next()
            .map_or(false, |c| c.is_ascii_lowercase())
    {
        return None;
    }

    if found_file.is_none()
        && raw_class_candidate
            .chars()
            .next()
            .map_or(false, |c| c.is_ascii_lowercase())
    {
        return None;
    }

    let class_name = declared_class.unwrap_or_else(|| raw_class_candidate.to_string());

    let namespace = if let Some(ns) = declared_ns {
        ns
    } else if let Some(ref fp) = found_file {
        resolve_file_psr4_namespace(fp, project_root, psr4_mappings)
            .unwrap_or_else(|| {
                let rel = if let Ok(s) = fp.strip_prefix(project_root) {
                    s.to_string_lossy().to_string()
                } else {
                    trimmed.to_string()
                };
                derive_namespace_from_relative_path(&rel, project_root, psr4_mappings)
            })
    } else {
        let rel_trimmed = if let Ok(s) = normalized_target.strip_prefix(project_root) {
            s.to_string_lossy().to_string()
        } else {
            trimmed.to_string()
        };
        derive_namespace_from_relative_path(&rel_trimmed, project_root, psr4_mappings)
    };

    let fqcn = if namespace.is_empty() {
        class_name.clone()
    } else {
        format!("{}\\{}", namespace, class_name)
    };

    Some(TargetClassInfo {
        fqcn,
        namespace,
        class_name,
    })
}

pub fn normalize_path(path: &Path) -> PathBuf {
    let mut components = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if let Some(std::path::Component::Normal(_)) = components.last() {
                    components.pop();
                } else {
                    components.push(comp);
                }
            }
            _ => components.push(comp),
        }
    }
    components.into_iter().collect()
}

fn derive_namespace_from_relative_path(
    rel_path_str: &str,
    _project_root: &Path,
    psr4_mappings: &[(String, String)],
) -> String {
    let clean = rel_path_str.replace('\\', "/");
    let norm = normalize_path(Path::new(&clean));
    let norm_str = norm.to_string_lossy().replace('\\', "/");
    let mut parts: Vec<&str> = norm_str
        .split('/')
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .collect();
    if parts.is_empty() {
        return "App".to_string();
    }
    // Remove last component (the file itself)
    parts.pop();

    if parts.is_empty() {
        return "App".to_string();
    }

    if parts[0] == "app" {
        parts.remove(0);
        let mut ns_parts = vec!["App".to_string()];
        for p in parts {
            ns_parts.push(to_pascal_case(p));
        }
        return ns_parts.join("\\");
    }

    let joined_dir = parts.join("/");
    for (ns_prefix, dir_prefix) in psr4_mappings {
        let clean_dir = dir_prefix.trim_matches('/').replace('\\', "/");
        let clean_ns = ns_prefix.trim_end_matches('\\');
        if joined_dir == clean_dir {
            return clean_ns.to_string();
        }
        let prefix_with_slash = format!("{}/", clean_dir);
        if joined_dir.starts_with(&prefix_with_slash) {
            let rem = &joined_dir[prefix_with_slash.len()..];
            let sub_parts: Vec<String> = rem.split('/').map(to_pascal_case).collect();
            return format!("{}\\{}", clean_ns, sub_parts.join("\\"));
        }
    }

    let is_app_psr4 = psr4_mappings.iter().any(|(ns, _)| ns.starts_with("App"));
    if is_app_psr4
        && (parts[0] == "Models"
            || parts[0] == "Services"
            || parts[0] == "Http"
            || parts[0] == "Controllers")
    {
        let mut ns_parts = vec!["App".to_string()];
        for p in parts {
            ns_parts.push(to_pascal_case(p));
        }
        return ns_parts.join("\\");
    }

    parts
        .into_iter()
        .map(to_pascal_case)
        .collect::<Vec<String>>()
        .join("\\")
}

pub fn generate_alias_for_class(namespace: &str, class_name: &str) -> String {
    if namespace.ends_with("Models") || namespace.ends_with("Model") {
        format!("{}Model", class_name)
    } else if namespace.ends_with("Services") || namespace.ends_with("Service") {
        format!("{}Service", class_name)
    } else if let Some(last_seg) = namespace.rsplit('\\').next() {
        if !last_seg.is_empty() && last_seg != class_name {
            format!("{}{}", last_seg, class_name)
        } else {
            format!("{}Alias", class_name)
        }
    } else {
        format!("{}Alias", class_name)
    }
}

fn scan_declared_classes(source: &str, mask: &[bool]) -> HashSet<String> {
    let mut declared = HashSet::new();
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }
        let mut is_decl = false;
        let mut kw_len = 0;
        if i + 6 <= n && bytes[i..i + 6].eq_ignore_ascii_case(b"class ") {
            kw_len = 5;
            is_decl = true;
        } else if i + 10 <= n && bytes[i..i + 10].eq_ignore_ascii_case(b"interface ") {
            kw_len = 9;
            is_decl = true;
        } else if i + 6 <= n && bytes[i..i + 6].eq_ignore_ascii_case(b"trait ") {
            kw_len = 5;
            is_decl = true;
        } else if i + 5 <= n && bytes[i..i + 5].eq_ignore_ascii_case(b"enum ") {
            kw_len = 4;
            is_decl = true;
        }

        if is_decl {
            if i == 0 || !is_migrate_word_byte(bytes[i - 1]) {
                let mut cur = i + kw_len;
                while cur < n
                    && (bytes[cur] == b' '
                        || bytes[cur] == b'\t'
                        || bytes[cur] == b'\r'
                        || bytes[cur] == b'\n')
                {
                    cur += 1;
                }
                let name_start = cur;
                while cur < n && is_migrate_word_byte(bytes[cur]) {
                    cur += 1;
                }
                if cur > name_start {
                    let name = &source[name_start..cur];
                    if !name.is_empty() {
                        declared.insert(name.to_string());
                    }
                }
                i = cur;
                continue;
            }
        }
        i += 1;
    }
    declared
}

fn scan_existing_uses(
    source: &str,
    mask: &[bool],
) -> (HashSet<String>, HashMap<String, String>) {
    let mut use_lines = HashSet::new();
    let mut imported_short_names = HashMap::new();
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }
        if i + 4 <= n
            && bytes[i..i + 4].eq_ignore_ascii_case(b"use ")
            && (i == 0 || !is_migrate_word_byte(bytes[i - 1]))
        {
            let mut b_idx = i;
            while b_idx > 0
                && (bytes[b_idx - 1] == b' '
                    || bytes[b_idx - 1] == b'\t'
                    || bytes[b_idx - 1] == b'\r'
                    || bytes[b_idx - 1] == b'\n')
            {
                b_idx -= 1;
            }
            if b_idx > 0 && bytes[b_idx - 1] == b')' {
                i += 4;
                continue;
            }

            let mut cur = i + 4;
            while cur < n && bytes[cur] != b';' && bytes[cur] != b'\n' {
                cur += 1;
            }
            if cur < n && bytes[cur] == b';' {
                let stmt = source[i..=cur].trim();
                use_lines.insert(stmt.to_string());

                let inner = source[i + 4..cur].trim();
                if let Some(as_pos) = inner.find(" as ") {
                    let fqcn = inner[..as_pos].trim().trim_start_matches('\\');
                    let alias = inner[as_pos + 4..].trim();
                    imported_short_names.insert(alias.to_string(), fqcn.to_string());
                } else {
                    let fqcn = inner.trim().trim_start_matches('\\');
                    let short_name = fqcn.rsplit('\\').next().unwrap_or(fqcn);
                    imported_short_names.insert(short_name.to_string(), fqcn.to_string());
                }
                i = cur + 1;
                continue;
            }
        }
        i += 1;
    }
    (use_lines, imported_short_names)
}

fn find_existing_namespace(source: &str, mask: &[bool]) -> Option<(String, usize, usize)> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }
        if i + 10 <= n
            && bytes[i..i + 10].eq_ignore_ascii_case(b"namespace ")
            && (i == 0 || !is_migrate_word_byte(bytes[i - 1]))
        {
            let start = i;
            let mut cur = i + 10;
            while cur < n && bytes[cur] != b';' && bytes[cur] != b'{' && bytes[cur] != b'\n' {
                cur += 1;
            }
            if cur < n && bytes[cur] == b';' {
                let ns_name = source[i + 10..cur].trim().trim_matches('\\').to_string();
                let mut end = cur + 1;
                while end < n && (bytes[end] == b' ' || bytes[end] == b'\t') {
                    end += 1;
                }
                if end < n && bytes[end] == b'\r' {
                    end += 1;
                }
                if end < n && bytes[end] == b'\n' {
                    end += 1;
                }
                return Some((ns_name, start, end));
            }
        }
        i += 1;
    }
    None
}

fn has_class_or_function_declaration(source: &str, mask: &[bool]) -> bool {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }
        if i == 0 || !is_migrate_word_byte(bytes[i - 1]) {
            if i + 6 <= n && bytes[i..i + 6].eq_ignore_ascii_case(b"class ") {
                return true;
            }
            if i + 10 <= n && bytes[i..i + 10].eq_ignore_ascii_case(b"interface ") {
                return true;
            }
            if i + 6 <= n && bytes[i..i + 6].eq_ignore_ascii_case(b"trait ") {
                return true;
            }
            if i + 5 <= n && bytes[i..i + 5].eq_ignore_ascii_case(b"enum ") {
                return true;
            }
            if i + 9 <= n && bytes[i..i + 9].eq_ignore_ascii_case(b"function ") {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn find_top_level_code_start(source: &str) -> usize {
    let trimmed = source.trim_start();
    let leading_ws = source.len() - trimmed.len();
    if trimmed.starts_with("declare") {
        if let Some(semi) = trimmed.find(';') {
            let mut after = leading_ws + semi + 1;
            while after < source.len()
                && (source.as_bytes()[after] == b' ' || source.as_bytes()[after] == b'\t')
            {
                after += 1;
            }
            if after < source.len() && source.as_bytes()[after] == b'\r' {
                after += 1;
            }
            if after < source.len() && source.as_bytes()[after] == b'\n' {
                after += 1;
            }
            if after < source.len() && source.as_bytes()[after] == b'\n' {
                after += 1;
            }
            return after;
        }
    }
    0
}

// =========================================================================
// Step 0.00091: echo → print(), print → println(), Sys output → Debug
// =========================================================================

fn migrate_replace_facade_method(source: &str, from: &str, to: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut i = 0;
    while i + from.len() <= n {
        if mask[i] && &bytes[i..i + from.len()] == from.as_bytes() {
            let after = i + from.len();
            let boundary_ok = after >= n || !is_migrate_word_byte(bytes[after]);
            if boundary_ok {
                edits.push(TextEdit {
                    start: i,
                    end: after,
                    replacement: to.to_string(),
                });
                i = after;
                continue;
            }
        }
        i += 1;
    }
    apply_text_edits(source, edits)
}

fn apply_text_edits(source: &str, mut edits: Vec<TextEdit>) -> (String, usize) {
    if edits.is_empty() {
        return (source.to_string(), 0);
    }
    let count = edits.len();
    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }
    (result, count)
}

fn preceded_by_function_keyword(source: &str, pos: usize) -> bool {
    let before = source[..pos].trim_end();
    if before.ends_with("function") {
        let prefix_len = before.len() - "function".len();
        return prefix_len == 0
            || (!source.as_bytes()[prefix_len - 1].is_ascii_alphanumeric()
                && source.as_bytes()[prefix_len - 1] != b'_');
    }
    false
}

fn scan_statement_semicolon(source: &str, mask: &[bool], start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut depth: i32 = 0;
    let mut i = start;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b';' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Rewrites output calls after controller echoes have already become returns.
/// Order: `Sys::print` → `Debug::println`, bare `print` → `println`, then `echo` → `print`.
pub fn migrate_debug_output(source: &str) -> (String, usize) {
    let (mut current, mut count) = migrate_replace_facade_method(source, "Sys::print", "Debug::println");
    let (next, c) = migrate_replace_facade_method(&current, "Sys::echo", "Debug::print");
    count += c;
    current = next;
    let (next, c) = migrate_replace_facade_method(&current, "Sys::dd", "Debug::dd");
    count += c;
    current = next;

    let mask = build_code_mask(&current);
    let bytes = current.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut i = 0;
    while i < n {
        if is_standalone_keyword_at(&current, &mask, i, "print") && !preceded_by_function_keyword(&current, i) {
            let mut p = i + 5;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }
            if p < n && bytes[p] == b'(' && mask[p] {
                edits.push(TextEdit {
                    start: i,
                    end: i + 5,
                    replacement: "println".to_string(),
                });
            } else if let Some(semi) = scan_statement_semicolon(&current, &mask, p) {
                let expr = current[p..semi].trim();
                if !expr.is_empty() {
                    edits.push(TextEdit {
                        start: i,
                        end: semi,
                        replacement: format!("println({expr})"),
                    });
                }
            }
            i += 5;
            continue;
        }
        if is_standalone_keyword_at(&current, &mask, i, "echo") && !preceded_by_function_keyword(&current, i) {
            let mut p = i + 4;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }
            if p < n && bytes[p] == b'!' && mask[p] {
                let mut q = p + 1;
                while q < n && (bytes[q] == b' ' || bytes[q] == b'\t') {
                    q += 1;
                }
                if q < n && bytes[q] == b'(' {
                    edits.push(TextEdit {
                        start: i,
                        end: q,
                        replacement: "print".to_string(),
                    });
                }
            } else if p < n && bytes[p] == b'(' && mask[p] {
                edits.push(TextEdit {
                    start: i,
                    end: i + 4,
                    replacement: "print".to_string(),
                });
            } else if let Some(semi) = scan_statement_semicolon(&current, &mask, p) {
                let expr = current[p..semi].trim();
                if !expr.is_empty() {
                    edits.push(TextEdit {
                        start: i,
                        end: semi,
                        replacement: format!("print({expr})"),
                    });
                }
            }
            i += 4;
            continue;
        }
        i += 1;
    }
    let (rewritten, c) = apply_text_edits(&current, edits);
    (rewritten, count + c)
}

// =========================================================================
// Step 0.0009: Migrate Controller / Action Echo to Response Returns
// =========================================================================

pub fn migrate_controller_echo(source: &str) -> (String, usize, Vec<String>) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut warnings = Vec::new();
    let mut count = 0;
    let mut i = 0;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        if i > 0 && is_migrate_word_byte(bytes[i - 1]) {
            i += 1;
            continue;
        }

        if i + 4 <= n && bytes[i..i + 4].eq_ignore_ascii_case(b"echo") {
            let after_echo = i + 4;
            if after_echo < n && is_migrate_word_byte(bytes[after_echo]) {
                i = after_echo;
                continue;
            }

            let mut b_idx = i;
            while b_idx > 0 && (bytes[b_idx - 1] == b' ' || bytes[b_idx - 1] == b'\t' || bytes[b_idx - 1] == b'\r' || bytes[b_idx - 1] == b'\n') {
                b_idx -= 1;
            }
            if b_idx >= 2 && (&bytes[b_idx - 2..b_idx] == b"::" || &bytes[b_idx - 2..b_idx] == b"->") {
                i = after_echo;
                continue;
            }
            if b_idx >= 1 && bytes[b_idx - 1] == b'$' {
                i = after_echo;
                continue;
            }

            let mut p = after_echo;
            while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }

            // 1) View::render(...)
            let view_render = if p + 12 <= n && bytes[p..p + 12].eq_ignore_ascii_case(b"View::render") {
                Some(12)
            } else if p + 13 <= n && bytes[p..p + 13].eq_ignore_ascii_case(b"\\View::render") {
                Some(13)
            } else {
                None
            };

            if let Some(_) = view_render {
                let mut semi = p;
                while semi < n && bytes[semi] != b';' && bytes[semi] != b'\n' {
                    semi += 1;
                }
                if semi < n && bytes[semi] == b';' {
                    let call_expr = source[p..semi].trim();
                    edits.push(TextEdit {
                        start: i,
                        end: semi + 1,
                        replacement: format!("return Response::html({});", call_expr),
                    });
                    count += 1;
                    i = semi + 1;
                    continue;
                }
            }

            // 2) Response::html(...) / Response::json(...)
            let is_response = (p + 10 <= n && bytes[p..p + 10].eq_ignore_ascii_case(b"Response::"))
                || (p + 11 <= n && bytes[p..p + 11].eq_ignore_ascii_case(b"\\Response::"));

            if is_response {
                edits.push(TextEdit {
                    start: i,
                    end: p,
                    replacement: "return ".to_string(),
                });
                count += 1;
                i = p;
                continue;
            }

            // 3) json_encode(...)
            let is_json = if p + 11 <= n && bytes[p..p + 11].eq_ignore_ascii_case(b"json_encode") {
                Some(11)
            } else if p + 12 <= n && bytes[p..p + 12].eq_ignore_ascii_case(b"\\json_encode") {
                Some(12)
            } else {
                None
            };

            if let Some(json_len) = is_json {
                let mut cp = p + json_len;
                while cp < n && bytes[cp] != b'(' {
                    cp += 1;
                }
                if cp < n {
                    let mut depth = 0;
                    let mut close_paren = None;
                    let mut cur = cp;
                    while cur < n {
                        if mask[cur] {
                            if bytes[cur] == b'(' {
                                depth += 1;
                            } else if bytes[cur] == b')' {
                                depth -= 1;
                                if depth == 0 {
                                    close_paren = Some(cur);
                                    break;
                                }
                            }
                        }
                        cur += 1;
                    }
                    if let Some(end_paren) = close_paren {
                        let mut semi = end_paren + 1;
                        while semi < n && (bytes[semi] == b' ' || bytes[semi] == b'\t') {
                            semi += 1;
                        }
                        if semi < n && bytes[semi] == b';' {
                            let args = source[cp + 1..end_paren].trim();
                            let parts = split_top_level_args(args);
                            let value = parts.first().map(|s| s.trim()).unwrap_or("");
                            if parts.len() > 1 {
                                warnings.push(format!(
                                    "echo json_encode flags were dropped; Response::json keeps the value only: {args}"
                                ));
                            }
                            edits.push(TextEdit {
                                start: i,
                                end: semi + 1,
                                replacement: format!("return Response::json({value});"),
                            });
                            count += 1;
                            i = semi + 1;
                            continue;
                        }
                    }
                }
            }

            i = after_echo;
            continue;
        }

        i += 1;
    }

    let mut result = source.to_string();
    if !edits.is_empty() {
        edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
        for edit in edits {
            result.replace_range(edit.start..edit.end, &edit.replacement);
        }
    }

    let (after_fn_echo, fn_count) = migrate_function_echo_and_view_returns(&result);
    count += fn_count;

    (after_fn_echo, count, warnings)
}

fn find_matching_brace_in_mask(source: &str, mask: &[bool], open_brace: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut depth = 0usize;
    let mut i = open_brace;
    while i < n {
        if mask[i] {
            if bytes[i] == b'{' {
                depth += 1;
            } else if bytes[i] == b'}' {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

fn detect_line_indent(source: &str, pos: usize) -> String {
    let start = get_line_start(source, pos);
    let bytes = source.as_bytes();
    let mut end = start;
    while end < bytes.len() && (bytes[end] == b' ' || bytes[end] == b'\t') {
        end += 1;
    }
    source[start..end].to_string()
}

fn find_stmt_end_in_mask(source: &str, mask: &[bool], start: usize, limit: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < limit {
        if mask[i] {
            match bytes[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                }
                b';' if depth == 0 => return Some(i),
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn is_standalone_keyword_at(source: &str, mask: &[bool], pos: usize, kw: &str) -> bool {
    let bytes = source.as_bytes();
    let n = bytes.len();
    if pos + kw.len() > n || !mask[pos] {
        return false;
    }
    if !bytes[pos..pos + kw.len()].eq_ignore_ascii_case(kw.as_bytes()) {
        return false;
    }
    if pos > 0 && is_migrate_word_byte(bytes[pos - 1]) {
        return false;
    }
    let after = pos + kw.len();
    if after < n && is_migrate_word_byte(bytes[after]) {
        return false;
    }
    let mut b_idx = pos;
    while b_idx > 0
        && (bytes[b_idx - 1] == b' '
            || bytes[b_idx - 1] == b'\t'
            || bytes[b_idx - 1] == b'\r'
            || bytes[b_idx - 1] == b'\n')
    {
        b_idx -= 1;
    }
    if b_idx >= 2 && (&bytes[b_idx - 2..b_idx] == b"::" || &bytes[b_idx - 2..b_idx] == b"->") {
        return false;
    }
    if b_idx >= 1 && bytes[b_idx - 1] == b'$' {
        return false;
    }
    true
}

fn migrate_function_echo_and_view_returns(source: &str) -> (String, usize) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0usize;
    let mut i = 0usize;

    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }
        if !is_standalone_keyword_at(source, &mask, i, "function") {
            i += 1;
            continue;
        }

        let mut p = i + 8;
        while p < n && (!mask[p] || bytes[p].is_ascii_whitespace()) {
            p += 1;
        }
        if p < n && bytes[p] == b'&' {
            p += 1;
            while p < n && (!mask[p] || bytes[p].is_ascii_whitespace()) {
                p += 1;
            }
        }
        // Must be a named function/method (not an anonymous closure `function (...)`)
        if p >= n || !(bytes[p].is_ascii_alphabetic() || bytes[p] == b'_') {
            i += 8;
            continue;
        }
        while p < n && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_') {
            p += 1;
        }
        while p < n && (!mask[p] || bytes[p].is_ascii_whitespace()) {
            p += 1;
        }
        if p >= n || bytes[p] != b'(' {
            i += 8;
            continue;
        }

        let Some(close_paren) = find_matching_paren(source, &mask, p) else {
            i += 8;
            continue;
        };

        let mut q = close_paren + 1;
        let mut open_brace = None;
        while q < n {
            if mask[q] {
                if bytes[q] == b'{' {
                    open_brace = Some(q);
                    break;
                } else if bytes[q] == b';' {
                    break;
                }
            }
            q += 1;
        }
        let Some(body_open) = open_brace else {
            i = q.max(close_paren + 1);
            continue;
        };
        let Some(body_close) = find_matching_brace_in_mask(source, &mask, body_open) else {
            i = body_open + 1;
            continue;
        };

        let body_start = body_open + 1;
        let body_end = body_close;
        let fn_indent = detect_line_indent(source, i);
        let body_indent = format!("{}    ", fn_indent);

        // Scan function body while skipping nested closures / inner functions / anonymous classes
        struct EchoStmt {
            start: usize,
            end: usize,
            args: Vec<String>,
        }
        struct ViewRenderStmt {
            start: usize,
            end: usize,
            call_expr: String,
        }
        struct ReturnStmt {
            start: usize,
            end: usize,
            is_bare: bool,
        }

        let mut echo_stmts: Vec<EchoStmt> = Vec::new();
        let mut view_stmts: Vec<ViewRenderStmt> = Vec::new();
        let mut return_stmts: Vec<ReturnStmt> = Vec::new();

        let mut cur = body_start;
        while cur < body_end {
            if !mask[cur] {
                cur += 1;
                continue;
            }

            // Skip nested function / anonymous class bodies
            if is_standalone_keyword_at(source, &mask, cur, "function")
                || is_standalone_keyword_at(source, &mask, cur, "class")
            {
                let mut k = cur;
                while k < body_end && !(mask[k] && (bytes[k] == b'{' || bytes[k] == b';')) {
                    k += 1;
                }
                if k < body_end && bytes[k] == b'{' {
                    if let Some(nested_end) = find_matching_brace_in_mask(source, &mask, k) {
                        cur = nested_end + 1;
                        continue;
                    }
                }
                cur += 1;
                continue;
            }

            if is_standalone_keyword_at(source, &mask, cur, "echo") {
                if let Some(semi) = find_stmt_end_in_mask(source, &mask, cur + 4, body_end) {
                    let raw_args = source[cur + 4..semi].trim();
                    let args = split_top_level_args(raw_args)
                        .into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>();
                    if !args.is_empty() {
                        echo_stmts.push(EchoStmt {
                            start: cur,
                            end: semi + 1,
                            args,
                        });
                    }
                    cur = semi + 1;
                    continue;
                }
            } else if is_standalone_keyword_at(source, &mask, cur, "print") {
                if let Some(semi) = find_stmt_end_in_mask(source, &mask, cur + 5, body_end) {
                    let raw_arg = source[cur + 5..semi].trim();
                    if !raw_arg.is_empty() {
                        echo_stmts.push(EchoStmt {
                            start: cur,
                            end: semi + 1,
                            args: vec![raw_arg.to_string()],
                        });
                    }
                    cur = semi + 1;
                    continue;
                }
            } else if is_standalone_keyword_at(source, &mask, cur, "return") {
                if let Some(semi) = find_stmt_end_in_mask(source, &mask, cur + 6, body_end) {
                    let expr = source[cur + 6..semi].trim();
                    return_stmts.push(ReturnStmt {
                        start: cur,
                        end: semi + 1,
                        is_bare: expr.is_empty(),
                    });
                    cur = semi + 1;
                    continue;
                }
            } else if is_standalone_keyword_at(source, &mask, cur, "View")
                && cur + 12 <= body_end
                && bytes[cur..cur + 12].eq_ignore_ascii_case(b"View::render")
            {
                let mut prev = cur;
                while prev > body_start && bytes[prev - 1].is_ascii_whitespace() {
                    prev -= 1;
                }
                let is_stmt_start = prev == body_start
                    || matches!(bytes[prev - 1], b';' | b'{' | b'}' | b':');
                if is_stmt_start {
                    if let Some(semi) = find_stmt_end_in_mask(source, &mask, cur + 12, body_end) {
                        view_stmts.push(ViewRenderStmt {
                            start: cur,
                            end: semi + 1,
                            call_expr: source[cur..semi].trim().to_string(),
                        });
                        cur = semi + 1;
                        continue;
                    }
                }
            }

            cur += 1;
        }

        let has_trailing_code = |pos_after_stmt: usize| -> bool {
            let mut k = pos_after_stmt;
            while k < body_end {
                if mask[k] && !bytes[k].is_ascii_whitespace() {
                    return true;
                }
                k += 1;
            }
            false
        };

        let ends_with_return = return_stmts
            .last()
            .map_or(false, |r| !has_trailing_code(r.end));

        if echo_stmts.is_empty() {
            if view_stmts.len() == 1 && !ends_with_return {
                let vr = &view_stmts[0];
                if !has_trailing_code(vr.end) {
                    edits.push(TextEdit {
                        start: vr.start,
                        end: vr.end,
                        replacement: format!("return {};", vr.call_expr),
                    });
                    count += 1;
                }
            }
        } else {
            let out_var = if source[body_start..body_end].contains("$output") {
                "$__output"
            } else {
                "$output"
            };

            edits.push(TextEdit {
                start: body_start,
                end: body_start,
                replacement: format!("\n{}{} = '';", body_indent, out_var),
            });

            for es in &echo_stmts {
                let stmt_indent = detect_line_indent(source, es.start);
                let mut rep = String::new();
                for (idx, arg) in es.args.iter().enumerate() {
                    if idx > 0 {
                        rep.push('\n');
                        rep.push_str(&stmt_indent);
                    }
                    rep.push_str(&format!("{} += {};", out_var, arg));
                }
                edits.push(TextEdit {
                    start: es.start,
                    end: es.end,
                    replacement: rep,
                });
                count += 1;
            }

            if let Some(last_vr) = view_stmts.last() {
                if !has_trailing_code(last_vr.end) {
                    edits.push(TextEdit {
                        start: last_vr.start,
                        end: last_vr.end,
                        replacement: format!("{} += {};", out_var, last_vr.call_expr),
                    });
                    count += 1;
                }
            }

            for rs in &return_stmts {
                if rs.is_bare {
                    edits.push(TextEdit {
                        start: rs.start,
                        end: rs.end,
                        replacement: format!("return {};", out_var),
                    });
                }
            }

            if !ends_with_return {
                let mut insert_pos = body_end;
                while insert_pos > body_start
                    && (bytes[insert_pos - 1] == b' ' || bytes[insert_pos - 1] == b'\t')
                {
                    insert_pos -= 1;
                }
                let prefix = if insert_pos > body_start && bytes[insert_pos - 1] == b'\n' {
                    ""
                } else {
                    "\n"
                };
                edits.push(TextEdit {
                    start: insert_pos,
                    end: insert_pos,
                    replacement: format!("{}{}return {};\n", prefix, body_indent, out_var),
                });
            }
        }

        i = body_close + 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }

    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }

    (result, count)
}

fn rewrite_php_extensions_in_literal(
    lit: &str,
    view_targets: Option<&std::collections::HashSet<String>>,
) -> (String, usize) {
    let lower = lit.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ftp://")
        || lower.starts_with("mailto:")
    {
        return (lit.to_string(), 0);
    }

    let mut out = String::with_capacity(lit.len() + 8);
    let bytes = lit.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut count = 0usize;

    let is_ext_boundary = |idx: usize| -> bool {
        if idx >= n {
            return true;
        }
        matches!(
            bytes[idx],
            b'?' | b'#' | b'/' | b'\\' | b' ' | b'\t' | b'\r' | b'\n' | b',' | b';' | b')' | b']' | b'}' | b'\'' | b'"'
        )
    };

    while i < n {
        if bytes[i] == b'.' {
            if i + 10 <= n
                && lit[i..i + 10].eq_ignore_ascii_case(".blade.php")
                && is_ext_boundary(i + 10)
            {
                out.push_str(".rade.rhp");
                i += 10;
                count += 1;
                continue;
            }
            if i + 6 <= n
                && lit[i..i + 6].eq_ignore_ascii_case(".phtml")
                && is_ext_boundary(i + 6)
            {
                out.push_str(".rade.rhp");
                i += 6;
                count += 1;
                continue;
            }
            if i + 4 <= n
                && lit[i..i + 4].eq_ignore_ascii_case(".php")
                && is_ext_boundary(i + 4)
            {
                // Extract the segment up to `.php` to check if it's autoload.php or a view template
                let seg_start = lit[..i]
                    .rfind(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\'' | '"' | ',' | ';'))
                    .map(|p| p + 1)
                    .unwrap_or(0);
                let path_seg = &lit[seg_start..i + 4];
                if path_seg.to_ascii_lowercase().ends_with("autoload.php") {
                    out.push_str(&lit[i..i + 4]);
                    i += 4;
                    continue;
                }
                let is_known_view = is_view_path_string(path_seg)
                    || view_targets.map_or(false, |set| {
                        let norm = path_seg.trim_start_matches("./").trim_start_matches('/');
                        let base = Path::new(norm).file_name().and_then(|f| f.to_str()).unwrap_or("");
                        set.contains(norm) || (!base.is_empty() && set.contains(base))
                    });
                if is_known_view {
                    out.push_str(".rade.rhp");
                } else {
                    out.push_str(".rhp");
                }
                i += 4;
                count += 1;
                continue;
            }
        }
        let ch = lit[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, count)
}

pub fn migrate_php_extension_strings(
    source: &str,
    view_targets: Option<&std::collections::HashSet<String>>,
) -> (String, usize) {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut count = 0usize;
    let mut i = 0usize;

    while i < n {
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'#' && !(i + 1 < n && bytes[i + 1] == b'[') {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let q = bytes[i];
            let content_start = i + 1;
            let mut j = content_start;
            while j < n {
                if bytes[j] == b'\\' && j + 1 < n {
                    j += 2;
                    continue;
                }
                if bytes[j] == q {
                    break;
                }
                j += 1;
            }
            if j < n {
                let inner = &source[content_start..j];
                if inner.contains(".php") || inner.contains(".PHP") || inner.contains(".phtml") || inner.contains(".PHTML") {
                    let (replaced, c) = rewrite_php_extensions_in_literal(inner, view_targets);
                    if c > 0 {
                        edits.push(TextEdit {
                            start: content_start,
                            end: j,
                            replacement: replaced,
                        });
                        count += c;
                    }
                }
                i = j + 1;
                continue;
            }
            break;
        }
        i += 1;
    }

    if edits.is_empty() {
        return (source.to_string(), 0);
    }
    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }
    (result, count)
}

fn split_top_level_args(args: &str) -> Vec<&str> {
    if args.trim().is_empty() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut start = 0;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in args.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && q == '"' {
                escaped = true;
                continue;
            }
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            ',' if paren == 0 && bracket == 0 && brace == 0 => {
                parts.push(&args[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&args[start..]);
    parts
}

fn strip_named_arg(arg: &str) -> &str {
    let trimmed = arg.trim();
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() || !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return trimmed;
    }
    let mut i = 1;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    let mut j = i;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b':' && (j + 1 >= bytes.len() || bytes[j + 1] != b':') {
        trimmed[j + 1..].trim()
    } else {
        trimmed
    }
}

const JSON_HEX_TAG: u64 = 1;
const JSON_HEX_AMP: u64 = 2;
const JSON_HEX_APOS: u64 = 4;
const JSON_HEX_QUOT: u64 = 8;
const JSON_FORCE_OBJECT: u64 = 16;
const JSON_NUMERIC_CHECK: u64 = 32;
const JSON_UNESCAPED_SLASHES: u64 = 64;
const JSON_PRETTY_PRINT: u64 = 128;
const JSON_UNESCAPED_UNICODE: u64 = 256;
const JSON_PARTIAL_OUTPUT_ON_ERROR: u64 = 512;
const JSON_PRESERVE_ZERO_FRACTION: u64 = 1024;
const JSON_UNESCAPED_LINE_TERMINATORS: u64 = 2048;
const JSON_INVALID_UTF8_IGNORE: u64 = 1_048_576;
const JSON_INVALID_UTF8_SUBSTITUTE: u64 = 2_097_152;
const JSON_THROW_ON_ERROR: u64 = 4_194_304;
const JSON_HTML_FLAGS: u64 = JSON_HEX_TAG | JSON_HEX_AMP | JSON_HEX_APOS | JSON_HEX_QUOT;

const JSON_OBJECT_AS_ARRAY: u64 = 1;
const JSON_BIGINT_AS_STRING: u64 = 2;

fn migrate_json_calls(source: &str) -> (String, Vec<String>) {
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();
    let names = [
        "json_last_error_msg",
        "json_last_error",
        "json_validate",
        "json_encode",
        "json_decode",
    ];
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut warnings = Vec::new();
    let mut i = 0;
    while i < n {
        if !mask[i] || (i > 0 && is_migrate_word_byte(bytes[i - 1])) {
            i += 1;
            continue;
        }
        let mut matched = None;
        for name in names {
            let len = name.len();
            if i + len <= n
                && bytes[i..i + len].eq_ignore_ascii_case(name.as_bytes())
                && (i + len == n || !is_migrate_word_byte(bytes[i + len]))
            {
                matched = Some((name, len));
                break;
            }
        }
        let Some((name, len)) = matched else {
            i += 1;
            continue;
        };
        let mut start = i;
        if start > 0 && bytes[start - 1] == b'\\' {
            start -= 1;
        }
        let mut p = i + len;
        while p < n && (bytes[p] == b' ' || bytes[p] == b'\t') {
            p += 1;
        }
        if p >= n || bytes[p] != b'(' {
            i += len;
            continue;
        }
        let mut depth = 0i32;
        let mut end = None;
        let mut cur = p;
        while cur < n {
            if mask[cur] {
                if bytes[cur] == b'(' {
                    depth += 1;
                } else if bytes[cur] == b')' {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(cur);
                        break;
                    }
                }
            }
            cur += 1;
        }
        let Some(end_paren) = end else {
            i += len;
            continue;
        };
        let args = split_top_level_args(&source[p + 1..end_paren]);
        let replacement = match name {
            "json_encode" => rewrite_json_encode(&args, &mut warnings),
            "json_decode" => rewrite_json_decode(&args, &mut warnings),
            "json_validate" => rewrite_json_validate(&args, &mut warnings),
            "json_last_error" => Some("Json::lastError()".to_string()),
            "json_last_error_msg" => Some("Json::lastErrorMsg()".to_string()),
            _ => None,
        };
        if let Some(replacement) = replacement {
            edits.push(TextEdit {
                start,
                end: end_paren + 1,
                replacement,
            });
        }
        i = end_paren + 1;
    }

    if edits.is_empty() {
        return (source.to_string(), warnings);
    }
    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    let mut result = source.to_string();
    for edit in edits {
        result.replace_range(edit.start..edit.end, &edit.replacement);
    }
    (result, warnings)
}

fn rewrite_json_encode(args: &[&str], warnings: &mut Vec<String>) -> Option<String> {
    let value = strip_named_arg(args.first().copied().unwrap_or(""));
    if args.len() <= 1 {
        return Some(format!("Json::encode({value})"));
    }
    let flags_expr = strip_named_arg(args[1]);
    let depth_expr = args.get(2).map(|arg| strip_named_arg(arg));
    let Some(bits) = parse_json_flag_expr(flags_expr) else {
        warnings.push(format!(
            "json_encode flags were not a constant expression and were dropped: {flags_expr}"
        ));
        return Some(format!("Json::encode({value})"));
    };
    let mut depth = None;
    if let Some(expr) = depth_expr {
        match expr.parse::<i64>() {
            Ok(n) => depth = Some(n),
            Err(_) => warnings.push(format!(
                "json_encode depth was not an integer literal and was dropped: {expr}"
            )),
        }
    }
    Some(format!(
        "Json::encode({value}{})",
        json_options_dict(bits, depth, flags_expr, warnings)
    ))
}

fn rewrite_json_decode(args: &[&str], warnings: &mut Vec<String>) -> Option<String> {
    let json = strip_named_arg(args.first().copied().unwrap_or(""));
    if let Some(second) = args.get(1) {
        let assoc = strip_named_arg(second);
        let associative = matches!(
            assoc,
            "true"
                | "TRUE"
                | "True"
                | "1"
                | "null"
                | "NULL"
                | "JSON_OBJECT_AS_ARRAY"
                | "\\JSON_OBJECT_AS_ARRAY"
        );
        let explicit_false = matches!(assoc, "false" | "FALSE" | "False" | "0");
        if explicit_false {
            warnings.push(
                "json_decode associative false has no object mode; migrated to Json::decode"
                    .to_string(),
            );
        } else if !associative {
            warnings.push(format!(
                "json_decode associative argument was dropped: {assoc}"
            ));
        }
    }
    let mut pairs = Vec::new();
    if let Some(third) = args.get(2) {
        let depth_expr = strip_named_arg(third);
        match depth_expr.parse::<i64>() {
            Ok(n) => {
                if n != 512 {
                    pairs.push(format!("\"depth\" => {n}"));
                }
            }
            Err(_) => warnings.push(format!(
                "json_decode depth was not an integer literal and was dropped: {depth_expr}"
            )),
        }
    }
    if let Some(fourth) = args.get(3) {
        let flags_expr = strip_named_arg(fourth);
        if let Some(bits) = parse_json_flag_expr(flags_expr) {
            let silent = JSON_OBJECT_AS_ARRAY;
            let warned = JSON_INVALID_UTF8_IGNORE | JSON_INVALID_UTF8_SUBSTITUTE;
            let known = silent | warned | JSON_BIGINT_AS_STRING | JSON_THROW_ON_ERROR;
            if bits & warned != 0 {
                warnings.push(format!(
                    "json_decode flags have no options-dict key and were dropped: {flags_expr}"
                ));
            }
            if bits & !known != 0 {
                warnings.push(format!(
                    "json_decode flags contained unknown bits and were dropped: {flags_expr}"
                ));
            }
            if bits & JSON_BIGINT_AS_STRING != 0 {
                pairs.push("\"bigintAsString\" => true".to_string());
            }
            if bits & JSON_THROW_ON_ERROR != 0 {
                pairs.push("\"throwOnError\" => true".to_string());
            }
        } else {
            warnings.push(format!(
                "json_decode flags were not a constant expression and were dropped: {flags_expr}"
            ));
        }
    }
    if pairs.is_empty() {
        Some(format!("Json::decode({json})"))
    } else {
        Some(format!("Json::decode({json}, [{}])", pairs.join(", ")))
    }
}

fn rewrite_json_validate(args: &[&str], warnings: &mut Vec<String>) -> Option<String> {
    let json = strip_named_arg(args.first().copied().unwrap_or(""));
    if args.len() > 1 {
        warnings.push("json_validate extra arguments were dropped".to_string());
    }
    Some(format!("Json::validate({json})"))
}

fn parse_json_flag_expr(expr: &str) -> Option<u64> {
    let mut bits = 0u64;
    let mut current = String::new();
    let mut paren = 0i32;
    for ch in expr.chars() {
        match ch {
            '(' => {
                paren += 1;
                current.push(ch);
            }
            ')' => {
                paren = paren.saturating_sub(1);
                current.push(ch);
            }
            '|' if paren == 0 => {
                bits |= json_flag_token(current.trim())?;
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        bits |= json_flag_token(current.trim())?;
    }
    Some(bits)
}

fn json_flag_token(token: &str) -> Option<u64> {
    let name = token.trim().trim_start_matches('\\');
    if let Ok(n) = name.parse::<u64>() {
        return Some(n);
    }
    Some(match name {
        "JSON_HEX_TAG" => JSON_HEX_TAG,
        "JSON_HEX_AMP" => JSON_HEX_AMP,
        "JSON_HEX_APOS" => JSON_HEX_APOS,
        "JSON_HEX_QUOT" => JSON_HEX_QUOT,
        "JSON_FORCE_OBJECT" => JSON_FORCE_OBJECT,
        "JSON_NUMERIC_CHECK" => JSON_NUMERIC_CHECK,
        "JSON_UNESCAPED_SLASHES" => JSON_UNESCAPED_SLASHES,
        "JSON_PRETTY_PRINT" => JSON_PRETTY_PRINT,
        "JSON_UNESCAPED_UNICODE" => JSON_UNESCAPED_UNICODE,
        "JSON_PARTIAL_OUTPUT_ON_ERROR" => JSON_PARTIAL_OUTPUT_ON_ERROR,
        "JSON_PRESERVE_ZERO_FRACTION" => JSON_PRESERVE_ZERO_FRACTION,
        "JSON_UNESCAPED_LINE_TERMINATORS" => JSON_UNESCAPED_LINE_TERMINATORS,
        "JSON_INVALID_UTF8_IGNORE" => JSON_INVALID_UTF8_IGNORE,
        "JSON_INVALID_UTF8_SUBSTITUTE" => JSON_INVALID_UTF8_SUBSTITUTE,
        "JSON_THROW_ON_ERROR" => JSON_THROW_ON_ERROR,
        "JSON_OBJECT_AS_ARRAY" => JSON_OBJECT_AS_ARRAY,
        "JSON_BIGINT_AS_STRING" => JSON_BIGINT_AS_STRING,
        _ => return None,
    })
}

fn json_options_dict(
    bits: u64,
    depth: Option<i64>,
    original: &str,
    warnings: &mut Vec<String>,
) -> String {
    let silent = JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_THROW_ON_ERROR;
    let warned = JSON_PARTIAL_OUTPUT_ON_ERROR
        | JSON_INVALID_UTF8_IGNORE
        | JSON_INVALID_UTF8_SUBSTITUTE
        | JSON_UNESCAPED_LINE_TERMINATORS;
    let known = JSON_HTML_FLAGS
        | JSON_FORCE_OBJECT
        | JSON_NUMERIC_CHECK
        | JSON_PRETTY_PRINT
        | JSON_PRESERVE_ZERO_FRACTION
        | silent
        | warned;
    if bits & warned != 0 {
        warnings.push(format!(
            "json_encode flags have no options-dict key and were dropped: {original}"
        ));
    }
    if bits & !known != 0 {
        warnings.push(format!(
            "json_encode flags contained unknown bits and were dropped: {original}"
        ));
    }
    let mut pairs = Vec::new();
    if bits & JSON_PRETTY_PRINT != 0 {
        pairs.push("\"pretty\" => true".to_string());
    }
    if bits & JSON_FORCE_OBJECT != 0 {
        pairs.push("\"forceObject\" => true".to_string());
    }
    if bits & JSON_PRESERVE_ZERO_FRACTION != 0 {
        pairs.push("\"preserveZeroFraction\" => true".to_string());
    }
    if bits & JSON_NUMERIC_CHECK != 0 {
        pairs.push("\"numericCheck\" => true".to_string());
    }
    if bits & JSON_HTML_FLAGS != 0 {
        pairs.push("\"html\" => true".to_string());
    }
    if let Some(depth) = depth {
        if depth != 512 {
            pairs.push(format!("\"depth\" => {depth}"));
        }
    }
    if pairs.is_empty() {
        String::new()
    } else {
        format!(", [{}]", pairs.join(", "))
    }
}

/// Ensure an `rhp.toml` manifest exists in `project_root`. If not, initialize it
/// using metadata from `composer.json` (if available) or the directory name.
pub fn ensure_project_manifest(project_root: &Path, fix: bool) -> io::Result<(bool, Option<String>)> {
    let rhp_toml = project_root.join("rhp.toml");
    let rpm_toml = project_root.join("rpm.toml");
    if rhp_toml.exists() || rpm_toml.exists() {
        return Ok((false, None));
    }

    if !fix {
        return Ok((true, Some("Would initialize rhp.toml manifest with PSR-4 autoloading".to_string())));
    }

    // Try reading composer.json
    let composer_json = project_root.join("composer.json");
    let mut pkg_name = project_root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "rhp-project".to_string());
    if let Some((_, last)) = pkg_name.split_once('/') {
        pkg_name = last.to_string();
    }
    let mut pkg_desc = Some("Migrated RHP project".to_string());
    let mut psr4_map: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();

    if composer_json.exists() {
        if let Ok(content) = fs::read_to_string(&composer_json) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(n) = val.get("name").and_then(|v| v.as_str()) {
                    let cleaned = if let Some((_, r)) = n.split_once('/') {
                        r
                    } else {
                        n
                    };
                    pkg_name = cleaned.to_string();
                }
                if let Some(d) = val.get("description").and_then(|v| v.as_str()) {
                    pkg_desc = Some(d.to_string());
                }
                if let Some(psr4) = val
                    .get("autoload")
                    .and_then(|a| a.get("psr-4"))
                    .and_then(|p| p.as_object())
                {
                    for (k, v) in psr4 {
                        if let Some(dir_str) = v.as_str() {
                            psr4_map.insert(k.clone(), dir_str.to_string());
                        }
                    }
                }
            }
        }
    }

    if psr4_map.is_empty() {
        if project_root.join("app").is_dir() {
            psr4_map.insert("App\\".to_string(), "app/".to_string());
        } else if project_root.join("src").is_dir() {
            psr4_map.insert("App\\".to_string(), "src/".to_string());
        } else {
            psr4_map.insert("App\\".to_string(), "./".to_string());
        }
    }

    let mut manifest = Manifest::new(pkg_name);
    manifest.package.description = pkg_desc;
    manifest.autoload.psr4 = psr4_map;

    if let Err(e) = manifest.save_to_file(&rhp_toml) {
        return Err(io::Error::new(io::ErrorKind::Other, format!("Failed to create rhp.toml: {}", e)));
    }

    Ok((true, Some(format!("Initialized rhp.toml manifest in {}", project_root.display()))))
}

/// Scans source code for unsupported PHP features (outside comments and strings)
/// and returns diagnostic warning messages without failing or halting migration.
pub fn scan_for_unsupported_php_features(source: &str, file_name: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let mask = build_code_mask(source);
    let bytes = source.as_bytes();
    let n = bytes.len();

    let mut i = 0;
    while i < n {
        if !mask[i] {
            i += 1;
            continue;
        }

        // Variable variable: $$
        if bytes[i] == b'$' && i + 1 < n && bytes[i + 1] == b'$' {
            let line_num = source[..i].chars().filter(|&c| c == '\n').count() + 1;
            warnings.push(format!(
                "In '{}':{} - Dynamic variable variable '$$' is unsupported in RHP. Please replace with an explicit array or map.",
                file_name, line_num
            ));
            i += 2;
            continue;
        }

        // eval(...)
        if (i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_'))
            && bytes[i..].starts_with(b"eval")
        {
            let after = i + 4;
            if after < n && (bytes[after] == b' ' || bytes[after] == b'\t' || bytes[after] == b'(') {
                let line_num = source[..i].chars().filter(|&c| c == '\n').count() + 1;
                warnings.push(format!(
                    "In '{}':{} - 'eval()' is unsupported in RHP. Code execution cannot be evaluated dynamically at runtime.",
                    file_name, line_num
                ));
                i = after;
                continue;
            }
        }

        // goto <label>
        if (i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_'))
            && bytes[i..].starts_with(b"goto")
        {
            let after = i + 4;
            if after < n && (bytes[after] == b' ' || bytes[after] == b'\t') {
                let line_num = source[..i].chars().filter(|&c| c == '\n').count() + 1;
                warnings.push(format!(
                    "In '{}':{} - 'goto' statement is unsupported in RHP. Please restructure control flow using loops or functions.",
                    file_name, line_num
                ));
                i = after;
                continue;
            }
        }

        i += 1;
    }

    warnings
}

fn wrap_receiver_if_needed(expr: &str) -> String {
    let t = expr.trim();
    if t.starts_with('(') && t.ends_with(')') {
        return t.to_string();
    }
    if t.starts_with('[') && t.ends_with(']') {
        return t.to_string();
    }
    if (t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')) {
        return t.to_string();
    }
    if t.starts_with('$')
        && t[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '[' || c == ']' || c == '\'' || c == '"' || c == '-' || c == '>')
    {
        return t.to_string();
    }
    if t.chars().any(|c| c.is_whitespace() || matches!(c, '+' | '-' | '*' | '/' | '?' | ':')) {
        format!("({})", t)
    } else {
        t.to_string()
    }
}

fn is_standalone_fn_call_prefix(source: &str, mask: &[bool], fn_start: usize) -> Option<usize> {
    if fn_start > 0 {
        let prev = source.as_bytes()[fn_start - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' {
            return None;
        }
    }
    let mut scan = fn_start;
    let mut actual_start = fn_start;
    if scan > 0 && source.as_bytes()[scan - 1] == b'\\' && mask[scan - 1] {
        actual_start = scan - 1;
        scan = actual_start;
    }
    while scan > 0 && source.as_bytes()[scan - 1].is_ascii_whitespace() {
        scan -= 1;
    }
    if scan >= 2 {
        let tail = &source.as_bytes()[scan - 2..scan];
        if tail == b"->" || tail == b"::" {
            return None;
        }
    }
    if scan >= 8 {
        let before = &source[..scan];
        if before.ends_with("function") {
            let fn_kw_start = scan - 8;
            if fn_kw_start == 0
                || !source.as_bytes()[fn_kw_start - 1].is_ascii_alphanumeric()
                    && source.as_bytes()[fn_kw_start - 1] != b'_'
            {
                return None;
            }
        }
    }
    Some(actual_start)
}

pub fn migrate_php_stdlib_to_rhp(source: &str, php_version: u32) -> (String, Vec<String>) {
    let mask = build_code_mask(source);
    let warnings = Vec::new();
    let mut edits: Vec<TextEdit> = Vec::new();

    let re_call = Regex::new(
        r"\b(file_get_contents|str_replace|dirname|header_remove|headers_sent|headers_list|http_response_code|header|implode|strpos|preg_match)\s*\(",
    )
    .unwrap();
    let re_after_false = Regex::new(r"^\s*(!=|==)\s*false\b").unwrap();
    let re_before_false = Regex::new(r"\bfalse\s*(!=|==)\s*$").unwrap();

    for caps in re_call.captures_iter(source) {
        let mat = caps.get(0).unwrap();
        let fn_mat = caps.get(1).unwrap();
        let fn_start = fn_mat.start();
        if !mask.get(fn_start).copied().unwrap_or(false) {
            continue;
        }
        let Some(call_start) = is_standalone_fn_call_prefix(source, &mask, fn_start) else {
            continue;
        };
        let open_paren = mat.end() - 1;
        let Some(close_paren) = find_matching_paren(source, &mask, open_paren) else {
            continue;
        };
        let args_str = &source[open_paren + 1..close_paren];
        let args = split_top_level_args(args_str);
        let fn_name = fn_mat.as_str();

        match fn_name {
            "file_get_contents" => {
                edits.push(TextEdit {
                    start: call_start,
                    end: open_paren + 1,
                    replacement: "File::getContent(".to_string(),
                });
            }
            "dirname" => {
                edits.push(TextEdit {
                    start: call_start,
                    end: open_paren + 1,
                    replacement: "Path::dirname(".to_string(),
                });
            }
            "header" => {
                edits.push(TextEdit {
                    start: call_start,
                    end: open_paren + 1,
                    replacement: "Response::header(".to_string(),
                });
            }
            "header_remove" => {
                edits.push(TextEdit {
                    start: call_start,
                    end: open_paren + 1,
                    replacement: "Response::withoutHeader(".to_string(),
                });
            }
            "headers_sent" => {
                edits.push(TextEdit {
                    start: call_start,
                    end: open_paren + 1,
                    replacement: "Response::headerSent(".to_string(),
                });
            }
            "headers_list" => {
                edits.push(TextEdit {
                    start: call_start,
                    end: open_paren + 1,
                    replacement: "Response::headers(".to_string(),
                });
            }
            "http_response_code" => {
                edits.push(TextEdit {
                    start: call_start,
                    end: open_paren + 1,
                    replacement: "Response::status(".to_string(),
                });
            }
            "str_replace" => {
                if args.len() == 4 {
                    edits.push(TextEdit {
                        start: call_start,
                        end: open_paren + 1,
                        replacement: "Str::replaceWithCount(".to_string(),
                    });
                }
            }
            "implode" => {
                if args.len() == 1 {
                    let arr = wrap_receiver_if_needed(args[0]);
                    edits.push(TextEdit {
                        start: call_start,
                        end: close_paren + 1,
                        replacement: format!("{}.join('')", arr),
                    });
                } else if args.len() == 2 {
                    let a0 = args[0].trim();
                    let a1 = args[1].trim();
                    let swapped = php_version < 8
                        && (a0.starts_with('[') || a0.starts_with("array("))
                        && (a1.starts_with('\'') || a1.starts_with('"'));
                    let (sep, arr) = if swapped { (a1, a0) } else { (a0, a1) };
                    let recv = wrap_receiver_if_needed(arr);
                    edits.push(TextEdit {
                        start: call_start,
                        end: close_paren + 1,
                        replacement: format!("{}.join({})", recv, sep),
                    });
                }
            }
            "preg_match" => {
                if args.len() == 2 {
                    let pat = args[0].trim();
                    let subj = wrap_receiver_if_needed(args[1]);
                    edits.push(TextEdit {
                        start: call_start,
                        end: close_paren + 1,
                        replacement: format!("{}.testRegex({})", subj, pat),
                    });
                } else if args.len() == 3 {
                    let pat = args[0].trim();
                    let subj = args[1].trim();
                    let target = args[2].trim().trim_start_matches('&').trim();
                    if !target.is_empty() {
                        edits.push(TextEdit {
                            start: call_start,
                            end: close_paren + 1,
                            replacement: format!("{} = RegexMatch::get({}, {})", target, subj, pat),
                        });
                    }
                }
            }
            "strpos" => {
                if args.len() == 2 || args.len() == 3 {
                    let h = wrap_receiver_if_needed(args[0]);
                    let n = args[1].trim();
                    let find_call = if args.len() == 3 {
                        format!("{}.find({}, {})", h, n, args[2].trim())
                    } else {
                        format!("{}.find({})", h, n)
                    };
                    if let Some(after_caps) = re_after_false.captures(&source[close_paren + 1..]) {
                        let m = after_caps.get(0).unwrap();
                        let op = after_caps.get(1).unwrap().as_str();
                        edits.push(TextEdit {
                            start: call_start,
                            end: close_paren + 1 + m.end(),
                            replacement: format!("{} {} null", find_call, op),
                        });
                    } else if let Some(before_caps) = re_before_false.captures(&source[..call_start]) {
                        let m = before_caps.get(0).unwrap();
                        let op = before_caps.get(1).unwrap().as_str();
                        edits.push(TextEdit {
                            start: m.start(),
                            end: close_paren + 1,
                            replacement: format!("null {} {}", op, find_call),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    if edits.is_empty() {
        return (source.to_string(), warnings);
    }

    // Sort back-to-front and skip any overlapping inner edits
    edits.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));
    let mut result = source.to_string();
    let mut last_start = usize::MAX;
    for edit in edits {
        if edit.end <= last_start {
            last_start = edit.start;
            result.replace_range(edit.start..edit.end, &edit.replacement);
        }
    }

    (result, warnings)
}

#[cfg(test)]
mod dot_operator_tests {
    use super::*;

    #[test]
    fn skips_dots_in_html_and_rade_markup_but_replaces_in_rade_expressions() {
        let input = concat!(
            "<@-- Comment with dot. Should stay. @>\n",
            "<div class=\"card\">\n",
            "  <style>.card { color: red; }</style>\n",
            "  <p>Hello world. Visit example.com for more info.</p>\n",
            "  <@ $first . ' ' . $last @>\n",
            "  <@! $prefix . $suffix @>\n",
            "  @if($a . $b == 'xy')\n",
            "    <span>Ok.</span>\n",
            "  @endif\n",
            "  <@?\n",
            "    // Comment dot.\n",
            "    $msg = \"a.b\" . $c;\n",
            "    $msg .= \"!\";\n",
            "  @>\n",
            "</div>\n",
        );

        let (out, count) = replace_dot_operators_with_file(input, "views/home.rade.rhp");
        assert!(out.contains("<@-- Comment with dot. Should stay. @>"));
        assert!(out.contains("<style>.card { color: red; }</style>"));
        assert!(out.contains("<p>Hello world. Visit example.com for more info.</p>"));
        assert!(out.contains("<span>Ok.</span>"));
        assert!(out.contains("<@ $first + ' ' + $last @>"));
        assert!(out.contains("<@! $prefix + $suffix @>"));
        assert!(out.contains("@if($a + $b == 'xy')"));
        assert!(out.contains("// Comment dot."));
        assert!(out.contains("$msg = \"a.b\" + $c;"));
        assert!(out.contains("$msg += \"!\";"));
        assert_eq!(count, 6);
    }

    #[test]
    fn replaces_dots_in_pure_rhp_while_preserving_strings_comments_and_floats() {
        let input = "$x = 3.14; $y = .5; // keep.\n$s = 'a.b' . $z;\n$s .= `c.d`;\n";
        let (out, count) = replace_dot_operators_with_file(input, "app/test.rhp");
        assert!(out.contains("$x = 3.14;"));
        assert!(out.contains("$y = .5;"));
        assert!(out.contains("// keep."));
        assert!(out.contains("$s = 'a.b' + $z;"));
        assert!(out.contains("$s += `c.d`;"));
        assert_eq!(count, 2);
    }

    #[test]
    fn test_interpolate_adjacent_concat_variables_reduces_dots() {
        let input1 = r#"
            $a = 'Hello ' + $name;
            $b = "Hi " + $user.name;
            $c = `Count: ` + $items[0];
        "#;
        let (out1, count1) = interpolate_adjacent_concat_variables(input1, "test.rhp");
        assert!(out1.contains(r#"$a = "Hello {$name}";"#), "out1 was: {}", out1);
        assert!(out1.contains(r#"$b = "Hi {$user.name}";"#), "out1 was: {}", out1);
        assert!(out1.contains(r#"$c = "Count: {$items[0]}";"#), "out1 was: {}", out1);
        assert_eq!(count1, 1);

        let input2 = r#"
            $a = $name + ' is here';
            $b = $user.age + " years old";
            $c = $role + ` is assigned`;
        "#;
        let (out2, count2) = interpolate_adjacent_concat_variables(input2, "test.rhp");
        assert!(out2.contains(r#"$a = "{$name} is here";"#), "out2 was: {}", out2);
        assert!(out2.contains(r#"$b = "{$user.age} years old";"#), "out2 was: {}", out2);
        assert!(out2.contains(r#"$c = "{$role} is assigned";"#), "out2 was: {}", out2);
        assert_eq!(count2, 1);

        // Combined chained case:
        // "hello " + $x + " how are you" -> "hello {$x} how are you"
        let input3 = r#"$info = "hello " + $x + " how are you";"#;
        let (out3, count3) = interpolate_adjacent_concat_variables(input3, "test.rhp");
        assert_eq!(out3, r#"$info = "hello {$x} how are you";"#);
        assert_eq!(count3, 1);
    }

    #[test]
    fn syntax_change_converts_dot_concat_and_arrow_member_access() {
        let src = r#"<?php
$msg = "Hi " . $user->name;
$msg .= "!";
$val = $user?->profile->getTitle();
$dyn = $obj->{$field};
$interp = "Hello {$user->name}";
$q = $db
    ->table('users')
    ->get();
"#;
        let opts = MigrateOptions {
            syntax_change: true,
            ..Default::default()
        };
        let res = migrate_source_with_options(src, "app.php", opts);
        let out = &res.migrated_content;
        assert!(out.contains(r#"$msg = "Hi " + $user.name;"#), "got: {}", out);
        assert!(out.contains(r#"$msg += "!";"#), "got: {}", out);
        assert!(out.contains("$val = $user?.profile.getTitle();"), "got: {}", out);
        assert!(out.contains("$dyn = $obj.{ $field };") || out.contains("$dyn = $obj.{$field};"), "got: {}", out);
        assert!(out.contains(r#"$interp = "Hello {$user.name}";"#), "got: {}", out);
        assert!(out.contains("$q = $db\n    .table('users')\n    .get();"), "got: {}", out);
    }

    #[test]
    fn syntax_change_rejects_rerun_and_idempotent_migrate_requires_syntax_change_first() {
        let dir = std::env::temp_dir().join(format!(
            "rhp_syntax_change_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.php");
        std::fs::write(&file, "<?php\n$x = 'a' . $user->name;\n").unwrap();

        // 1. Running `rhp migrate` before `--syntax-change` must error immediately
        let err_pending = migrate_path(&dir, MigrateOptions::default()).unwrap_err();
        assert_eq!(err_pending.kind(), std::io::ErrorKind::InvalidInput);

        // 2. Running `rhp migrate --syntax-change` succeeds once
        let sc_opts = MigrateOptions {
            syntax_change: true,
            init_manifest: false,
            ..Default::default()
        };
        let sc_rep = migrate_path(&dir, sc_opts).unwrap();
        assert_eq!(sc_rep.files_modified, 1);
        let after_sc = std::fs::read_to_string(&file).unwrap();
        assert!(after_sc.contains("$x = 'a' + $user.name;"), "got: {}", after_sc);

        // 3. Running `rhp migrate --syntax-change` a second time must error
        let err_rerun = migrate_path(&dir, sc_opts).unwrap_err();
        assert_eq!(err_rerun.kind(), std::io::ErrorKind::AlreadyExists);

        // 4. Running `rhp migrate` after `--syntax-change` succeeds and preserves `$user.name`
        let norm_opts = MigrateOptions {
            init_manifest: false,
            ..Default::default()
        };
        let rep = migrate_path(&dir, norm_opts).unwrap();
        assert_eq!(rep.files_scanned, 1);
        let rhp_file = dir.join("sample.rhp");
        let after_norm = std::fs::read_to_string(&rhp_file).unwrap();
        assert!(after_norm.contains("$user.name"), "got: {}", after_norm);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn return_type_operator_migration_and_syntax_change_state_detection() {
        let src = r#"
fun add($a: int, $b: int): int {
    return $a + $b;
}
$f = fn($x: int): int => $x * 2;
$ternary = $cond ? add(1, 2) : 0;
"#;
        let (out, count) = migrate_return_type_operator(src);
        assert_eq!(count, 2);
        assert!(out.contains("fun add($a: int, $b: int) -> int {"));
        assert!(out.contains("$f = fn($x: int) -> int => $x * 2;"));
        assert!(out.contains("$ternary = $cond ? add(1, 2) : 0;"));

        // Idempotent: second run makes 0 changes
        let (out2, count2) = migrate_return_type_operator(&out);
        assert_eq!(count2, 0);
        assert_eq!(out2, out);

        // Return-type `->` must NOT be misclassified as PendingArrow
        assert_eq!(detect_syntax_change_state(&out, "math.rhp"), SyntaxChangeState::Neutral);
    }
}

#[cfg(test)]
mod stdlib_migration_tests {
    use super::*;

    #[test]
    fn test_phase3_stdlib_migrations() {
        let src = r#"<?php
$c = file_get_contents($path, false, $ctx, 0, 100);
$s = str_replace('a', 'b', $subj, $count);
$s3 = str_replace('a', 'b', $subj);
$d = dirname($path, 2);
header('Content-Type: application/json');
header_remove('X-Powered-By');
$sent = headers_sent();
$list = headers_list();
$code = http_response_code(404);
setrawcookie('token', 'abc123XYZ', ['httponly' => true]);
$j1 = implode(',', $arr);
$j2 = implode($arr);
if (strpos($h, $n) !== false) {}
if (strpos($h, $n) === false) {}
$pos = strpos($h, $n);
$ok = preg_match('/\d+/', $subj);
preg_match('/(\d+)/', $subj, $matches);
"#;
        let res = migrate_source(src, "test.php");
        let out = &res.migrated_content;
        assert!(out.contains("File::getContent($path, false, $ctx, 0, 100)"), "got: {}", out);
        assert!(out.contains("Str::replaceWithCount('a', 'b', $subj, $count)"), "got: {}", out);
        assert!(out.contains("str_replace('a', 'b', $subj)"), "got: {}", out);
        assert!(out.contains("Path::dirname($path, 2)"), "got: {}", out);
        assert!(out.contains("Response::header('Content-Type: application/json')"), "got: {}", out);
        assert!(out.contains("Response::withoutHeader('X-Powered-By')"), "got: {}", out);
        assert!(out.contains("Response::headerSent()"), "got: {}", out);
        assert!(out.contains("Response::headers()"), "got: {}", out);
        assert!(out.contains("Response::status(404)"), "got: {}", out);
        assert!(out.contains("Response::rawCookie('token', 'abc123XYZ', ['httponly' => true])"), "got: {}", out);
        assert!(out.contains("$arr.join(',')"), "got: {}", out);
        assert!(out.contains("$arr.join('')"), "got: {}", out);
        assert!(out.contains("$h.find($n) != null"), "got: {}", out);
        assert!(out.contains("$h.find($n) == null"), "got: {}", out);
        assert!(out.contains("$pos = strpos($h, $n);"), "got: {}", out);
        assert!(out.contains("$subj.testRegex('/\\d+/')"), "got: {}", out);
        assert!(out.contains("$matches = RegexMatch::get($subj, '/(\\d+)/');"), "got: {}", out);
    }

    #[test]
    fn test_utf8_multibyte_char_boundary_no_panic() {
        let src = "<?php\n// comment\n$© = 1;\nclass Foo {\n    public function bar($a, $b = 1) {}\n}\n?>\n<footer>© 2026</footer>\n";
        let sigs = extract_function_signatures(src);
        assert_eq!(sigs.get("Foo::bar"), Some(&vec!["a".to_string(), "b".to_string()]));

        let res = migrate_source(src, "test.php");
        assert!(res.migrated_content.contains("<footer>© 2026</footer>"));
    }

    #[test]
    fn test_stdclass_6_step_migration_snapshots() {
        // Case 1: new stdClass + statically known field assignments
        let c1 = "<?php\n$order = new stdClass();\n$order->id = 10;\n$order->name = \"Book\";\n";
        let (out1, rep1) = migrate_stdclass_and_object_shapes(c1, "order.php");
        assert!(out1.contains("struct OrderPayload {\n    id: int,\n    name: string,\n}"), "got: {}", out1);
        assert!(out1.contains("$order = OrderPayload { id: 10, name: \"Book\" };"), "got: {}", out1);
        assert!(rep1.entries.iter().any(|e| e.needs_name_review && e.status == StdClassMigrationStatus::AutoConverted));

        // Case 2: (object)['a' => 1, 'b' => 'x']
        let c2 = "<?php\n$payload = (object)['a' => 1, 'b' => 'x'];\n";
        let (out2, rep2) = migrate_stdclass_and_object_shapes(c2, "cast.php");
        assert!(out2.contains("struct PayloadShape {\n    a: int,\n    b: string,\n}"), "got: {}", out2);
        assert!(out2.contains("$payload = PayloadShape { a: 1, b: 'x' };"), "got: {}", out2);
        assert!(rep2.entries.iter().any(|e| e.needs_name_review));

        // Case 3a: json_decode($s) with later property accesses -> X::fromJson($s)
        let c3a = "<?php\n$user = json_decode($raw);\necho $user->id;\necho $user->email;\n";
        let (out3a, _) = migrate_stdclass_and_object_shapes(c3a, "json_known.php");
        assert!(out3a.contains("struct UserPayload {\n    id: any,\n    email: any,\n}"), "got: {}", out3a);
        assert!(out3a.contains("$user = UserPayload::fromJson($raw);"), "got: {}", out3a);

        // Case 3b: json_decode($s, false) with no known keys -> json_decode($s, true)
        let c3b = "<?php\n$data = json_decode($raw, false);\n";
        let (out3b, rep3b) = migrate_stdclass_and_object_shapes(c3b, "json_dyn.php");
        assert!(out3b.contains("json_decode($raw, true)"), "got: {}", out3b);
        assert!(rep3b.entries.iter().any(|e| e.status == StdClassMigrationStatus::ConvertedWithWarning));

        // Case 4: DB::select with known columns -> struct; unknown -> dict
        let c4 = "<?php\n$rows = DB::select(\"SELECT id, title FROM posts\");\n";
        let (out4, _) = migrate_stdclass_and_object_shapes(c4, "db.php");
        assert!(out4.contains("struct RowsRow {\n    id: any,\n    title: any,\n}"), "got: {}", out4);

        // Case 5: PHPDoc array{id: int, name: string} -> struct
        let c5 = "<?php\n/** @var array{id: int, name: string} */\n$item = ['id' => 1, 'name' => 'A'];\n";
        let (out5, _) = migrate_stdclass_and_object_shapes(c5, "shape.php");
        assert!(out5.contains("struct ItemShape {\n    id: int,\n    name: string,\n}"), "got: {}", out5);
        assert!(out5.contains("$item = ItemShape { id: 1, name: 'A' };"), "got: {}", out5);

        // Case 6: Dynamic property access / property_exists / get_object_vars -> warning with file:line
        let c6 = "<?php\n$val = $obj->$dynKey;\nif (property_exists($obj, 'x')) {}\n$vars = get_object_vars($obj);\n";
        let (_, rep6) = migrate_stdclass_and_object_shapes(c6, "dyn.php");
        assert!(rep6.warnings.iter().any(|w| w.contains("dyn.php:2")));
        assert!(rep6.entries.iter().any(|e| e.status == StdClassMigrationStatus::Manual));
    }
}

/// Classification of each `stdClass` / object-shape migration action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdClassMigrationStatus {
    AutoConverted,
    ConvertedWithWarning,
    Manual,
}

/// Single entry in [`StdClassMigrationReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdClassMigrationEntry {
    pub file: String,
    pub line: usize,
    pub status: StdClassMigrationStatus,
    pub generated_struct_name: Option<String>,
    pub needs_name_review: bool,
    pub reason: String,
}

/// Full report emitted by [`migrate_stdclass_and_object_shapes`].
#[derive(Debug, Clone, Default)]
pub struct StdClassMigrationReport {
    pub entries: Vec<StdClassMigrationEntry>,
    pub warnings: Vec<String>,
}

fn infer_rhp_field_type_from_expr(expr: &str) -> &'static str {
    let t = expr.trim();
    if (t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')) {
        "string"
    } else if t == "true" || t == "false" {
        "bool"
    } else if t == "null" {
        "any"
    } else if t.starts_with('[') && t.ends_with(']') {
        "list"
    } else if t.parse::<i64>().is_ok() {
        "int"
    } else if t.parse::<f64>().is_ok() {
        "float"
    } else {
        "any"
    }
}

fn to_pascal_ident(raw: &str) -> String {
    let mut out = String::new();
    let mut cap_next = true;
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            if cap_next {
                out.extend(ch.to_uppercase());
                cap_next = false;
            } else {
                out.push(ch);
            }
        } else {
            cap_next = true;
        }
    }
    if out.is_empty() {
        "AutoStruct".to_string()
    } else {
        out
    }
}

fn unique_struct_name(base: &str, used: &mut std::collections::HashSet<String>) -> (String, bool) {
    if !used.contains(base) {
        used.insert(base.to_string());
        return (base.to_string(), false);
    }
    let mut idx = 2usize;
    loop {
        let candidate = format!("{}{}", base, idx);
        if !used.contains(&candidate) {
            used.insert(candidate.clone());
            return (candidate, true);
        }
        idx += 1;
    }
}

fn parse_kv_pairs(inner: &str) -> Option<Vec<(String, String)>> {
    let mut pairs = Vec::new();
    for part in inner.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let (k, v) = p.split_once("=>")?;
        let key = k.trim().trim_matches(|c| c == '\'' || c == '"').trim();
        if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        pairs.push((key.to_string(), v.trim().to_string()));
    }
    if pairs.is_empty() {
        None
    } else {
        Some(pairs)
    }
}

/// Detect and rewrite `stdClass`, `(object)[...]`, object-mode `json_decode`, `DB::select`,
/// PHPDoc `array{...}`, and dynamic property accesses in the 6-step order.
pub fn migrate_stdclass_and_object_shapes(
    source: &str,
    file_name: &str,
) -> (String, StdClassMigrationReport) {
    let mut report = StdClassMigrationReport::default();
    let mut lines: Vec<String> = source.lines().map(|l| l.to_string()).collect();
    let mut generated_structs: Vec<String> = Vec::new();
    let mut used_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut skip_lines: std::collections::HashSet<usize> = std::collections::HashSet::new();

    let re_new_stdclass =
        Regex::new(r#"^(\s*)\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*new\s+\\?stdClass\s*(?:\(\s*\))?\s*;\s*$"#)
            .unwrap();
    let re_object_cast =
        Regex::new(r#"^(\s*)\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*\(\s*object\s*\)\s*\[([^\]]+)\]\s*;\s*$"#)
            .unwrap();
    let re_json_decode_obj = Regex::new(
        r#"^(\s*)\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*\\?json_decode\s*\(\s*([^,)]+?)(?:\s*,\s*false)?\s*\)\s*;\s*$"#,
    )
    .unwrap();
    let re_db_select = Regex::new(
        r#"^(\s*)\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*DB::select\s*\(\s*["'](?i:SELECT)\s+([^"']+?)\s+(?i:FROM)\s+"#,
    )
    .unwrap();
    let re_phpdoc_shape = Regex::new(r#"@var\s+array\{([^}]+)\}"#).unwrap();
    let re_array_assign =
        Regex::new(r#"^(\s*)\$([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*\[([^\]]+)\]\s*;\s*$"#).unwrap();
    let re_dyn_prop = Regex::new(r#"\$[a-zA-Z_][a-zA-Z0-9_]*\s*->\s*\$[a-zA-Z_][a-zA-Z0-9_]*"#).unwrap();
    let re_dyn_fn = Regex::new(r#"\b(?:property_exists|get_object_vars)\s*\("#).unwrap();

    // Pass 1: new stdClass; $o->a = 1;
    for i in 0..lines.len() {
        if skip_lines.contains(&i) {
            continue;
        }
        if let Some(caps) = re_new_stdclass.captures(&lines[i]) {
            let indent = caps[1].to_string();
            let var_name = caps[2].to_string();
            let prop_assign_re = Regex::new(&format!(
                r#"^\s*\${}\s*->\s*([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*(.+?)\s*;\s*$"#,
                regex::escape(&var_name)
            ))
            .unwrap();
            let mut fields: Vec<(String, String, String)> = Vec::new();
            let mut j = i + 1;
            while j < lines.len() {
                if let Some(pcaps) = prop_assign_re.captures(&lines[j]) {
                    let fname = pcaps[1].to_string();
                    let val = pcaps[2].to_string();
                    let fty = infer_rhp_field_type_from_expr(&val).to_string();
                    fields.push((fname, fty, val));
                    skip_lines.insert(j);
                    j += 1;
                } else if lines[j].trim().is_empty() {
                    j += 1;
                } else {
                    break;
                }
            }
            if !fields.is_empty() {
                let base = format!("{}Payload", to_pascal_ident(&var_name));
                let (sname, _) = unique_struct_name(&base, &mut used_names);
                let mut decl = format!("struct {} {{\n", sname);
                let mut lit_parts = Vec::new();
                for (fname, fty, val) in &fields {
                    decl.push_str(&format!("    {}: {},\n", fname, fty));
                    lit_parts.push(format!("{}: {}", fname, val));
                }
                decl.push('}');
                generated_structs.push(decl);
                lines[i] = format!("{}${} = {} {{ {} }};", indent, var_name, sname, lit_parts.join(", "));
                report.entries.push(StdClassMigrationEntry {
                    file: file_name.to_string(),
                    line: i + 1,
                    status: StdClassMigrationStatus::AutoConverted,
                    generated_struct_name: Some(sname.clone()),
                    needs_name_review: true,
                    reason: format!("Converted `new stdClass` for `${}` to struct `{}` (review auto-generated name)", var_name, sname),
                });
            }
        }
    }

    // Pass 2: (object)['a' => 1, 'b' => 2]
    for i in 0..lines.len() {
        if skip_lines.contains(&i) {
            continue;
        }
        if let Some(caps) = re_object_cast.captures(&lines[i]) {
            let indent = caps[1].to_string();
            let var_name = caps[2].to_string();
            if let Some(pairs) = parse_kv_pairs(&caps[3]) {
                let base = format!("{}Shape", to_pascal_ident(&var_name));
                let (sname, _) = unique_struct_name(&base, &mut used_names);
                let mut decl = format!("struct {} {{\n", sname);
                let mut lit_parts = Vec::new();
                for (k, v) in &pairs {
                    let fty = infer_rhp_field_type_from_expr(v);
                    decl.push_str(&format!("    {}: {},\n", k, fty));
                    lit_parts.push(format!("{}: {}", k, v));
                }
                decl.push('}');
                generated_structs.push(decl);
                lines[i] = format!("{}${} = {} {{ {} }};", indent, var_name, sname, lit_parts.join(", "));
                report.entries.push(StdClassMigrationEntry {
                    file: file_name.to_string(),
                    line: i + 1,
                    status: StdClassMigrationStatus::AutoConverted,
                    generated_struct_name: Some(sname.clone()),
                    needs_name_review: true,
                    reason: format!("Converted `(object)[...]` cast to struct `{}` (review auto-generated name)", sname),
                });
            }
        }
    }

    // Pass 3: json_decode($s) / json_decode($s, false)
    for i in 0..lines.len() {
        if skip_lines.contains(&i) {
            continue;
        }
        if let Some(caps) = re_json_decode_obj.captures(&lines[i]) {
            let indent = caps[1].to_string();
            let var_name = caps[2].to_string();
            let arg = caps[3].trim().to_string();
            let prop_use_re = Regex::new(&format!(
                r#"\${}\s*->\s*([a-zA-Z_][a-zA-Z0-9_]*)\b"#,
                regex::escape(&var_name)
            ))
            .unwrap();
            let mut keys: Vec<String> = Vec::new();
            for line in lines.iter().skip(i + 1) {
                for pcaps in prop_use_re.captures_iter(line) {
                    let k = pcaps[1].to_string();
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            }
            if !keys.is_empty() {
                let base = format!("{}Payload", to_pascal_ident(&var_name));
                let (sname, _) = unique_struct_name(&base, &mut used_names);
                let mut decl = format!("struct {} {{\n", sname);
                for k in &keys {
                    decl.push_str(&format!("    {}: any,\n", k));
                }
                decl.push('}');
                generated_structs.push(decl);
                lines[i] = format!("{}${} = {}::fromJson({});", indent, var_name, sname, arg);
                report.entries.push(StdClassMigrationEntry {
                    file: file_name.to_string(),
                    line: i + 1,
                    status: StdClassMigrationStatus::AutoConverted,
                    generated_struct_name: Some(sname.clone()),
                    needs_name_review: true,
                    reason: format!("Converted object-mode `json_decode` to `{}::fromJson(...)`", sname),
                });
            } else {
                lines[i] = format!("{}${} = json_decode({}, true);", indent, var_name, arg);
                let msg = format!("{}:{}: `json_decode` object mode without known keys migrated to `dict` (`true`).", file_name, i + 1);
                report.warnings.push(msg.clone());
                report.entries.push(StdClassMigrationEntry {
                    file: file_name.to_string(),
                    line: i + 1,
                    status: StdClassMigrationStatus::ConvertedWithWarning,
                    generated_struct_name: None,
                    needs_name_review: false,
                    reason: msg,
                });
            }
        }
    }

    // Pass 4: DB::select with known SELECT column list
    for i in 0..lines.len() {
        if skip_lines.contains(&i) {
            continue;
        }
        if let Some(caps) = re_db_select.captures(&lines[i]) {
            let var_name = caps[2].to_string();
            let cols_raw = caps[3].trim();
            if cols_raw != "*" {
                let cols: Vec<String> = cols_raw
                    .split(',')
                    .filter_map(|c| {
                        let col = c.trim().split_whitespace().last().unwrap_or("").trim();
                        let col = col.rsplit('.').next().unwrap_or(col);
                        if !col.is_empty() && col.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
                            Some(col.to_string())
                        } else {
                            None
                        }
                    })
                    .collect();
                if !cols.is_empty() {
                    let base = format!("{}Row", to_pascal_ident(&var_name));
                    let (sname, _) = unique_struct_name(&base, &mut used_names);
                    let mut decl = format!("struct {} {{\n", sname);
                    for col in &cols {
                        decl.push_str(&format!("    {}: any,\n", col));
                    }
                    decl.push('}');
                    generated_structs.push(decl);
                    report.entries.push(StdClassMigrationEntry {
                        file: file_name.to_string(),
                        line: i + 1,
                        status: StdClassMigrationStatus::AutoConverted,
                        generated_struct_name: Some(sname.clone()),
                        needs_name_review: true,
                        reason: format!("Inferred struct `{}` from `DB::select` columns", sname),
                    });
                }
            }
        }
    }

    // Pass 5: PHPDoc array{k: type, ...} followed by fixed-key array literal
    for i in 0..lines.len() {
        if skip_lines.contains(&i) || i + 1 >= lines.len() {
            continue;
        }
        if let Some(doc_caps) = re_phpdoc_shape.captures(&lines[i]) {
            if let Some(arr_caps) = re_array_assign.captures(&lines[i + 1]) {
                let indent = arr_caps[1].to_string();
                let var_name = arr_caps[2].to_string();
                if let Some(pairs) = parse_kv_pairs(&arr_caps[3]) {
                    let mut shape_types: std::collections::HashMap<String, String> =
                        std::collections::HashMap::new();
                    for item in doc_caps[1].split(',') {
                        if let Some((k, t)) = item.split_once(':') {
                            shape_types.insert(k.trim().to_string(), t.trim().to_string());
                        }
                    }
                    let base = format!("{}Shape", to_pascal_ident(&var_name));
                    let (sname, _) = unique_struct_name(&base, &mut used_names);
                    let mut decl = format!("struct {} {{\n", sname);
                    let mut lit_parts = Vec::new();
                    for (k, v) in &pairs {
                        let fty = shape_types
                            .get(k)
                            .map(|s| s.as_str())
                            .unwrap_or_else(|| infer_rhp_field_type_from_expr(v));
                        decl.push_str(&format!("    {}: {},\n", k, fty));
                        lit_parts.push(format!("{}: {}", k, v));
                    }
                    decl.push('}');
                    generated_structs.push(decl);
                    lines[i + 1] =
                        format!("{}${} = {} {{ {} }};", indent, var_name, sname, lit_parts.join(", "));
                    report.entries.push(StdClassMigrationEntry {
                        file: file_name.to_string(),
                        line: i + 2,
                        status: StdClassMigrationStatus::AutoConverted,
                        generated_struct_name: Some(sname.clone()),
                        needs_name_review: true,
                        reason: format!("Converted PHPDoc `array{{...}}` to struct `{}`", sname),
                    });
                }
            }
        }
    }

    // Pass 6: Dynamic property access / property_exists / get_object_vars -> warning with file:line
    for (idx, line) in lines.iter().enumerate() {
        if skip_lines.contains(&idx) {
            continue;
        }
        if re_dyn_prop.is_match(line) || re_dyn_fn.is_match(line) {
            let msg = format!(
                "{}:{}: Dynamic object property access/inspection (`$o->$k`, `property_exists`, `get_object_vars`) requires `dict` or manual review.",
                file_name,
                idx + 1
            );
            report.warnings.push(msg.clone());
            report.entries.push(StdClassMigrationEntry {
                file: file_name.to_string(),
                line: idx + 1,
                status: StdClassMigrationStatus::Manual,
                generated_struct_name: None,
                needs_name_review: false,
                reason: msg,
            });
        }
    }

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len() + generated_structs.len());
    for (idx, line) in lines.into_iter().enumerate() {
        if !skip_lines.contains(&idx) {
            out_lines.push(line);
        }
    }
    if !generated_structs.is_empty() {
        let structs_block = generated_structs.join("\n\n");
        let insert_at = out_lines
            .iter()
            .position(|l| l.trim_start().starts_with("<?php"))
            .map(|p| p + 1)
            .unwrap_or(0);
        out_lines.insert(insert_at, structs_block);
    }

    let mut result = out_lines.join("\n");
    if source.ends_with('\n') && !result.ends_with('\n') {
        result.push('\n');
    }
    (result, report)
}



