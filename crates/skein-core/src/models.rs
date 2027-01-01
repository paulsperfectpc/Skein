//! The models and effort levels Skein can start an agent with. The worker puts nothing else onto a command line,
//! whatever a Hub sends.

use crate::skills::canonical_runtime;

/// The models and the effort levels a program can be started with. Empty where Skein cannot set it.
/// shortcut: only Claude, whose names (`opus`, `high`) stay valid and were tried. Add a program here when its own
/// command line has lasting names and somebody tried them.
pub fn choices(runtime: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match canonical_runtime(runtime).as_str() {
        "claude" => (&["fable", "opus", "sonnet", "haiku"], &["low", "medium", "high", "xhigh", "max"]),
        _ => (&[], &[]),
    }
}

/// Empty means: as the program decides itself.
pub fn is_choice(runtime: &str, model: &str, effort: &str) -> bool {
    let (models, efforts) = choices(runtime);
    (model.is_empty() || models.contains(&model)) && (effort.is_empty() || efforts.contains(&effort))
}

/// What the program is started with. A word that is not on the list is left out, so nothing a Hub sends becomes part
/// of a command by itself.
pub fn launch_args(runtime: &str, model: &str, effort: &str) -> Vec<String> {
    let (models, efforts) = choices(runtime);
    let known = |list: &[&'static str], word: &str| list.iter().find(|w| **w == word).map(|w| w.to_string());
    let mut args = Vec::new();
    if let Some(model) = known(models, model) {
        args.extend(["--model".to_string(), model]);
    }
    if let Some(effort) = known(efforts, effort) {
        args.extend(["--effort".to_string(), effort]);
    }
    args
}

/// A model as an app names it itself, fit to show: short, and only letters, digits and a few signs.
pub fn tidy_name(said: &str) -> String {
    said.trim().chars().filter(|c| c.is_ascii_alphanumeric() || " ._:/-".contains(*c)).take(60).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_words_from_the_list_reach_a_command_line() {
        assert_eq!(launch_args("claude-code", "opus", "high"), ["--model", "opus", "--effort", "high"]);
        assert_eq!(launch_args("claude", "", "low"), ["--effort", "low"]);
        assert!(launch_args("claude", "opus --dangerously-skip-permissions", "high; rm -rf ~").is_empty());
        assert!(launch_args("codex", "opus", "high").is_empty(), "no list for it, so nothing is set");
        assert!(is_choice("claude", "", "") && is_choice("claude", "haiku", "max"));
        assert!(!is_choice("claude", "gpt", "") && !is_choice("gemini", "", "high"));
        assert_eq!(tidy_name(" claude-haiku-5-5 <b>\n"), "claude-haiku-5-5 b");
    }
}
