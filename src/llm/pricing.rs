/// Estimates request USD cost using published per-1M-token reference rates.
/// Returns 0.0 when a custom/unknown model has no reference rate.
pub fn estimate_cost_usd(
    provider: &str,
    model: &str,
    prompt_tokens: u64,
    completion_tokens: u64,
) -> f64 {
    let m = model.to_lowercase();
    let stripped = m.split('/').next_back().unwrap_or(&m);

    // (input_usd_per_1m, output_usd_per_1m)
    let (in_rate, out_rate) = match stripped {
        // Google Gemini
        s if s.contains("gemini-2.5-pro") => (1.25, 10.00),
        s if s.contains("gemini-2.5-flash-lite") => (0.10, 0.40),
        s if s.contains("gemini-2.5-flash") => (0.30, 2.50),
        s if s.contains("gemini-2.0-flash-lite") => (0.075, 0.30),
        s if s.contains("gemini-2.0-flash") => (0.10, 0.40),
        s if s.contains("gemini-1.5-pro") => (1.25, 5.00),
        s if s.contains("gemini-1.5-flash") => (0.075, 0.30),
        // OpenAI
        s if s.contains("gpt-4.1-nano") => (0.10, 0.40),
        s if s.contains("gpt-4.1-mini") => (0.40, 1.60),
        s if s.contains("gpt-4.1") => (2.00, 8.00),
        s if s.contains("gpt-4o-mini") => (0.15, 0.60),
        s if s.contains("gpt-4o") => (2.50, 10.00),
        s if s.contains("o3-mini") || s.contains("o4-mini") => (1.10, 4.40),
        // Anthropic
        s if s.contains("claude") && s.contains("haiku") => (0.80, 4.00),
        s if s.contains("claude") && s.contains("opus") => (15.00, 75.00),
        s if s.contains("claude") && s.contains("sonnet") => (3.00, 15.00),
        _ => {
            let _ = provider;
            (0.0, 0.0)
        }
    };

    (prompt_tokens as f64 / 1_000_000.0) * in_rate
        + (completion_tokens as f64 / 1_000_000.0) * out_rate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_gemini_flash_cost() {
        let cost = estimate_cost_usd("gemini", "gemini-2.5-flash", 1_000_000, 1_000_000);
        assert!((cost - 2.80).abs() < 1e-6);
    }

    #[test]
    fn unknown_model_returns_zero() {
        assert_eq!(estimate_cost_usd("openai_compat", "my-local-llama", 5000, 1000), 0.0);
    }
}
