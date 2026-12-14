//! QwenCloud's Chat Completions thinking parameters.
//!
//! Model lists and per-model capabilities come dynamically from QwenCloud's
//! `/models` endpoint joined with the live OpenRouter catalog (just like
//! OpenAI, Anthropic, Google, and Groq). Only the request-body toggle for
//! thinking (`enable_thinking` alongside `reasoning_effort`) differs from
//! standard Chat Completions.

use serde_json::{Map, Value};

/// QwenCloud thinking parameters for the chosen `effort` (if any).
pub fn request_options(effort: Option<&str>) -> Map<String, Value> {
    let mut options = Map::new();
    match effort.filter(|e| !e.is_empty()) {
        Some("none") => {
            options.insert("enable_thinking".into(), Value::Bool(false));
        }
        Some(level) => {
            options.insert("enable_thinking".into(), Value::Bool(true));
            options.insert("reasoning_effort".into(), Value::String(level.into()));
        }
        None => {}
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn qwencloud_request_options_pass_dynamic_efforts_and_disable_thinking_for_none() {
        assert_eq!(
            Value::Object(request_options(Some("none"))),
            json!({"enable_thinking": false})
        );
        for level in ["minimal", "low", "medium", "high", "xhigh", "max"] {
            assert_eq!(
                Value::Object(request_options(Some(level))),
                json!({"enable_thinking": true, "reasoning_effort": level})
            );
        }
        assert_eq!(Value::Object(request_options(None)), json!({}));
        assert_eq!(Value::Object(request_options(Some(""))), json!({}));
    }
}
