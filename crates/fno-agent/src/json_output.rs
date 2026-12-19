//! The machine-output contract. See docs/architecture/json-output-contract.md.

/// True for the two spellings of the machine-output request.
pub fn is_flag(arg: &str) -> bool {
    arg == "--json" || arg == "-J"
}

/// True when the caller asked for JSON before any `--argv` or `--` boundary.
pub fn requested(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| a.as_str() != "--argv" && a.as_str() != "--")
        .any(|a| is_flag(a))
}

#[cfg(test)]
#[path = "json_output_tests.rs"]
mod tests;
