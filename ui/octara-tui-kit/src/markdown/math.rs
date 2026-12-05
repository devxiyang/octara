//! A deliberately small text fallback for common equations in a terminal.

pub(super) fn symbols(source: &str) -> String {
    let mut input = source.chars().peekable();
    let mut output = String::with_capacity(source.len());
    while let Some(ch) = input.next() {
        if ch == '\\' {
            let command: String = std::iter::from_fn(|| input.next_if(char::is_ascii_alphabetic)).collect();
            if let Some(value) = match command.as_str() {
                "alpha" => Some('α'),
                "beta" => Some('β'),
                "gamma" => Some('γ'),
                "delta" => Some('δ'),
                "theta" => Some('θ'),
                "lambda" => Some('λ'),
                "mu" => Some('μ'),
                "pi" => Some('π'),
                "sigma" => Some('σ'),
                "phi" => Some('φ'),
                "omega" => Some('ω'),
                "sum" => Some('∑'),
                "prod" => Some('∏'),
                "infty" => Some('∞'),
                "int" => Some('∫'),
                "le" | "leq" => Some('≤'),
                "ge" | "geq" => Some('≥'),
                "neq" => Some('≠'),
                "to" | "rightarrow" => Some('→'),
                "leftarrow" => Some('←'),
                "times" => Some('×'),
                "pm" => Some('±'),
                "cdot" => Some('·'),
                "sqrt" => Some('√'),
                "approx" => Some('≈'),
                _ => None,
            } {
                output.push(value);
            } else {
                output.push(ch);
                output.push_str(&command);
            }
        } else if ch == '^'
            && let Some(digit) = input.next_if(char::is_ascii_digit)
        {
            output.push(['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'][(digit as u8 - b'0') as usize]);
        } else {
            output.push(ch);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    #[test]
    fn renders_known_operators_and_retains_unknown_commands() {
        assert_eq!(super::symbols(r"\alpha^2 \le \sum \to \custom"), r"α² ≤ ∑ → \custom");
    }
}
