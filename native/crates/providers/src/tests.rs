//! Today's tests that reach a provider over HTTP, ported against
//! [`crate::fake`]: `test/llm.test.js` (the eight that stub `fetch`),
//! `llm-catalog.test.js`, `llm-catalog-refresh.test.js`,
//! `llm-google.test.js`, `qwencloud.test.js` (the two with HTTP) and
//! `codex.test.js` (the nine with HTTP or a login file). Each keeps its
//! cases and expected values; where Node stubbed a module this goes through
//! the same code over the fake's HTTP.

use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::Api;
use crate::fake::{Answer, Chunk, Fake, Seen};
use crate::{
    ApiMessage, AssistantMessage, CompletionRequest, Delta, Provider, ProviderConfig,
    ProviderError, ProviderId, ToolSchema,
};

fn config(id: ProviderId, key: &str) -> ProviderConfig {
    ProviderConfig {
        id,
        api_key: key.into(),
        enabled: true,
        connected: !key.is_empty(),
        cli: None,
    }
}

fn messages(value: Value) -> Vec<ApiMessage> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|m| ApiMessage(m.as_object().unwrap().clone()))
        .collect()
}

fn tools(value: Value) -> Vec<ToolSchema> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|t| ToolSchema(mcbench_json::stringify(t)))
        .collect()
}

fn request(
    model: &str,
    effort: Option<&str>,
    messages: Vec<ApiMessage>,
    tools: Vec<ToolSchema>,
) -> CompletionRequest {
    CompletionRequest {
        conversation_id: None,
        model: model.into(),
        effort: effort.map(String::from),
        messages,
        tools,
        chat: false,
        transcript: None,
    }
}

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("data: {}\n\n", mcbench_json::stringify(e)))
        .collect()
}

async fn complete(
    provider: &dyn Provider,
    request: &CompletionRequest,
) -> (Result<AssistantMessage, ProviderError>, Vec<Delta>) {
    let mut deltas = Vec::new();
    let result = provider
        .complete(request, &mut |d| deltas.push(d), &CancellationToken::new())
        .await;
    (result, deltas)
}

const CHAT: &str = "POST /openrouter.ai/api/v1/chat/completions";
const CATALOG: &str = "GET /openrouter.ai/api/v1/models";

#[tokio::test]
async fn chat_completion_routes_an_explicit_provider_and_low_reasoning_effort() {
    let fake = Fake::start().await;
    fake.on(CHAT, Answer::sse("data: {\"choices\":[{\"delta\":{\"content\":\"Horse Build\"}}]}\n\ndata: {\"choices\":[{\"finish_reason\":\"stop\",\"delta\":{}}]}\n"));
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::OpenRouter, "test-key"));
    let (result, _) = complete(
        &*provider,
        &request(
            "openai/gpt-5.6-luna",
            Some("low"),
            messages(json!([{"role": "user", "content": "Name a horse build"}])),
            Vec::new(),
        ),
    )
    .await;
    assert_eq!(result.unwrap().content, "Horse Build");
    let seen = &fake.seen()[0];
    assert_eq!(seen.header("authorization"), Some("Bearer test-key"));
    let body = seen.json();
    assert_eq!(body["model"], "openai/gpt-5.6-luna");
    assert_eq!(body["reasoning_effort"], "low");
    assert!(body.get("tools").is_none());
}

#[tokio::test]
async fn streamed_tool_deltas_retain_stable_call_ids() {
    let fake = Fake::start().await;
    fake.on(CHAT, Answer::sse(concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-one\",\"function\":{\"name\":\"build\",\"arguments\":\"{\\\"summary\\\":\\\"one\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call-two\",\"function\":{\"name\":\"bash\",\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"finish_reason\":\"tool_calls\",\"delta\":{}}]}\n",
    )));
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::OpenRouter, "test-key"));
    let (_, deltas) = complete(
        &*provider,
        &request(
            "test/tool-model",
            None,
            messages(json!([{"role": "user", "content": "Use tools"}])),
            tools(json!([{"type": "function", "function": {"name": "build", "parameters": {}}}])),
        ),
    )
    .await;
    let ids: Vec<String> = deltas
        .iter()
        .filter_map(|d| match d {
            Delta::ToolCall { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["call-one", "call-two"]);
}

#[tokio::test]
async fn gemini_tool_calls_come_apart_without_an_index_and_send_their_thought_signatures_back() {
    // As Gemini's OpenAI-compatible endpoint streams them: each call whole in
    // one chunk with no index, a thought signature on the first call of a
    // parallel batch, and finish_reason "stop" even with tool calls.
    let stream = concat!(
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"extra_content\":{\"google\":{\"thought_signature\":\"sig-one\"}},\"function\":{\"arguments\":\"{\\\"city\\\":\\\"Paris\\\"}\",\"name\":\"get_weather\"},\"id\":\"call-one\",\"type\":\"function\"}]},\"index\":0}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"function\":{\"arguments\":\"{\\\"city\\\":\\\"Tokyo\\\"}\",\"name\":\"get_weather\"},\"id\":\"call-two\",\"type\":\"function\"}]},\"index\":0}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"},\"finish_reason\":\"stop\",\"index\":0}],\"usage\":{\"completion_tokens\":32,\"prompt_tokens\":60,\"total_tokens\":92}}\n\n",
    );
    let route = "POST /generativelanguage.googleapis.com/v1beta/openai/chat/completions";
    let fake = Fake::start().await;
    fake.on(route, Answer::sse(stream));
    fake.on(route, Answer::sse("data: {\"choices\":[{\"delta\":{\"content\":\"18 in both\"},\"finish_reason\":\"stop\",\"index\":0}]}\n\n"));
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::Google, "test-key"));
    let tools =
        tools(json!([{"type": "function", "function": {"name": "get_weather", "parameters": {}}}]));
    let question = json!({"role": "user", "content": "Weather in Paris and Tokyo?"});
    let (first, _) = complete(
        &*provider,
        &request(
            "gemini-3.8-flash",
            Some("low"),
            messages(json!([question])),
            tools.clone(),
        ),
    )
    .await;
    let first = first.unwrap();
    assert_eq!(
        fake.seen()[0].header("authorization"),
        Some("Bearer test-key")
    );
    assert_eq!(fake.seen()[0].json()["reasoning_effort"], "low");
    let calls: Vec<Value> = first.tool_calls.iter().map(|c| c.to_json()).collect();
    assert_eq!(
        Value::Array(calls.clone()),
        json!([
            {"id": "call-one", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}, "extra_content": {"google": {"thought_signature": "sig-one"}}},
            {"id": "call-two", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Tokyo\"}"}},
        ])
    );
    let mut assistant = first.to_json();
    assistant.shift_remove("telemetry");
    let mut history = vec![question, Value::Object(assistant)];
    history.extend(
        first
            .tool_calls
            .iter()
            .map(|c| json!({"role": "tool", "tool_call_id": c.id, "content": "{\"c\":18}"})),
    );
    let (second, _) = complete(
        &*provider,
        &request(
            "gemini-3.8-flash",
            None,
            messages(Value::Array(history)),
            tools,
        ),
    )
    .await;
    assert_eq!(second.unwrap().content, "18 in both");
    assert_eq!(
        fake.seen()[1].json()["messages"][1]["tool_calls"],
        Value::Array(calls)
    );
}

#[tokio::test]
async fn a_provider_error_that_quotes_the_api_key_reaches_the_caller_with_key_in_its_place() {
    let key = ["sk", "proj", "FAKEfixture0123456789abcdefFAKE"].join("-");
    let fake = Fake::start().await;
    // OpenAI's 401 quotes the key it was sent (it shows only the ends of a
    // real one; the whole key is quoted here to test every copy).
    fake.on("POST /api.openai.com/v1/chat/completions", Answer::json(401, &json!({"error": {
        "message": format!("Incorrect API key provided: {key}. You can find your API key at https://platform.openai.com/account/api-keys. ({key})"),
        "type": "invalid_request_error", "code": "invalid_api_key"}})));
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::OpenAi, &key));
    let (result, _) = complete(
        &*provider,
        &request(
            "gpt-fixture",
            None,
            messages(json!([{"role": "user", "content": "hi"}])),
            Vec::new(),
        ),
    )
    .await;
    assert_eq!(
        result.unwrap_err().message,
        "LLM request failed (HTTP 401): Incorrect API key provided: [key]. You can find your API key at https://platform.openai.com/account/api-keys. ([key])"
    );
}

#[tokio::test]
async fn request_telemetry_survives_success_failure_and_incomplete_tool_streams_never_execute() {
    let fake = Fake::start().await;
    fake.on(CHAT, Answer::sse("data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":123,\"completion_tokens\":4,\"prompt_tokens_details\":{\"cached_tokens\":99}}}\n\n"));
    fake.on(CHAT, Answer::sse("data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"unfinished\",\"function\":{\"name\":\"build\",\"arguments\":\"{}\"}}]}}]}\n\n"));
    // A completion cut off after streaming text keeps that text as `reply`.
    fake.on(CHAT, Answer::sse("data: {\"choices\":[{\"delta\":{\"content\":\"First the \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"floor\"}}]}\n\n"));
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::OpenRouter, "test-key"));
    let run = request(
        "fixture",
        Some("max"),
        messages(json!([{"role": "user", "content": "Run"}])),
        Vec::new(),
    );
    let (result, _) = complete(&*provider, &run).await;
    assert_eq!(
        fake.seen()[0].json()["stream_options"]["include_usage"],
        true
    );
    let telemetry = result.unwrap().telemetry;
    let usage = telemetry.usage.unwrap();
    assert_eq!(usage.input_tokens, Some(123.0));
    assert_eq!(usage.cached_input_tokens, Some(99.0));
    assert_eq!(telemetry.effort.as_deref(), Some("max"));
    assert!(telemetry.wall_ms >= telemetry.first_delta_ms.unwrap());
    let (failed, _) = complete(&*provider, &run).await;
    let failed = failed.unwrap_err();
    assert!(
        failed.message.contains("without a finish reason"),
        "{}",
        failed.message
    );
    assert_eq!(failed.telemetry.unwrap().to_json()["failed"], true);
    let (cut, _) = complete(&*provider, &run).await;
    assert_eq!(cut.unwrap_err().reply, "First the floor");
}

#[tokio::test]
async fn anthropic_collects_input_cache_output_usage_and_requires_its_completion_event() {
    let mut events = vec![
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 10, "cache_creation_input_tokens": 20, "cache_read_input_tokens": 30, "output_tokens": 0}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ok"}}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 4}}),
        json!({"type": "message_stop"}),
    ];
    let fake = Fake::start().await;
    // The catalog lists the model's effort levels, so its thinking is summarized.
    fake.on(CATALOG, Answer::json(200, &json!({"data": [{"id": "anthropic/fixture", "reasoning": {"supported_efforts": ["low", "high"]}}]})));
    fake.on(
        "POST /api.anthropic.com/v1/messages",
        Answer::sse(&sse(&events)),
    );
    events.pop();
    fake.on(
        "POST /api.anthropic.com/v1/messages",
        Answer::sse(&sse(&events)),
    );
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::Anthropic, "test-key"));
    let reply = request(
        "fixture",
        None,
        messages(json!([{"role": "user", "content": "Reply"}])),
        Vec::new(),
    );
    let (result, _) = complete(&*provider, &reply).await;
    let sent = fake
        .seen()
        .into_iter()
        .find(|s| s.target.ends_with("/messages"))
        .unwrap();
    assert_eq!(
        sent.json()["thinking"],
        json!({"type": "adaptive", "display": "summarized", "block_binding": {"prefix_mismatch_behavior": "error"}})
    );
    let usage = result.unwrap().telemetry.usage.unwrap();
    assert_eq!(usage.input_tokens, Some(60.0));
    assert_eq!(usage.output_tokens, Some(4.0));
    assert_eq!(usage.cached_input_tokens, Some(30.0));
    let (result, _) = complete(&*provider, &reply).await;
    assert!(result.unwrap_err().message.contains("before message_stop"));
}

#[tokio::test]
async fn concurrent_catalog_lookups_share_one_fetch() {
    let fake = Fake::start().await;
    fake.on(
        CATALOG,
        Answer {
            status: 502,
            headers: Vec::new(),
            chunks: vec![Chunk::Wait(20)],
        },
    );
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::OpenRouter, "k"));
    let (a, b) = tokio::join!(
        provider.model_info("openai/gpt-5.5"),
        provider.model_info("openai/gpt-5.5")
    );
    assert!(a.is_err() && b.is_err());
    assert_eq!(fake.seen().len(), 1);
}

#[tokio::test]
async fn an_openrouter_outage_is_not_a_transient_anthropic_error_and_a_model_is_looked_up_once() {
    let stream = sse(&[
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 1, "output_tokens": 0}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ok"}}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
        json!({"type": "message_stop"}),
    ]);
    let messages_route = "POST /api.anthropic.com/v1/messages";
    let fake = Fake::start().await;
    fake.on(CATALOG, Answer::text(503, "unavailable"));
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::Anthropic, "test-key"));
    let reply = request(
        "fixture-2",
        None,
        messages(json!([{"role": "user", "content": "Reply"}])),
        Vec::new(),
    );
    let error = complete(&*provider, &reply).await.0.unwrap_err();
    assert!(
        error
            .message
            .contains("catalog could not describe fixture-2"),
        "{}",
        error.message
    );
    assert!(!error.retryable);
    assert!(!fake.seen().iter().any(|s| s.target.ends_with("/messages")));
    fake.on(CATALOG, Answer::json(200, &json!({"data": [{"id": "anthropic/fixture-2", "reasoning": {"supported_efforts": ["low", "high"]}}]})));
    fake.on(messages_route, Answer::sse(&stream));
    assert_eq!(complete(&*provider, &reply).await.0.unwrap().content, "ok");
    // Later requests skip the catalog, even after it goes down again.
    fake.on(CATALOG, Answer::text(503, "unavailable"));
    fake.on(messages_route, Answer::sse(&stream));
    let before = fake.seen().len();
    assert_eq!(complete(&*provider, &reply).await.0.unwrap().content, "ok");
    let after: Vec<String> = fake.seen()[before..]
        .iter()
        .map(|s| s.target.clone())
        .collect();
    assert_eq!(after, ["/api.anthropic.com/v1/messages"]);
}

#[tokio::test]
async fn the_catalog_is_fetched_at_start_and_on_a_timer_turns_read_the_last_one_and_a_failed_refresh_leaves_it()
 {
    let entry = |vision: bool| json!({"data": [{"id": "openai/fixture", "architecture": {"input_modalities": if vision { json!(["text", "image"]) } else { json!(["text"]) }}, "supported_parameters": ["tools"]}]});
    let fake = Fake::start().await;
    fake.on(CATALOG, Answer::json(200, &entry(true)));
    fake.on(CATALOG, Answer::json(200, &entry(false)));
    fake.on(CATALOG, Answer::text(503, "unavailable"));
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::OpenRouter, "k"));
    // The timer's period is CATALOG_REFRESH; here a shorter one stands in
    // for Node's mocked setInterval, long enough that a slow machine does
    // the steps between two fetches inside it. Each fetch is waited for.
    let period = Duration::from_secs(3);
    api.catalog.start_every(period);
    let image_input = || async {
        provider
            .model_info("openai/fixture")
            .await
            .unwrap()
            .image_input
    };
    let started = std::time::Instant::now();
    let bounded = |what: &str| {
        assert!(started.elapsed() < Duration::from_secs(60), "{what}");
    };
    // A turn before the first fetch has finished waits for that fetch.
    assert_eq!(image_input().await, Some(true));
    assert_eq!(image_input().await, Some(true));
    assert_eq!(fake.seen().len(), 1);
    // The timer's next fetch, read once its answer has come.
    while image_input().await != Some(false) {
        bounded("the timer's second fetch");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fake.seen().len(), 2);
    // The one after it fails, and the catalog stays.
    while fake.seen().len() < 3 {
        bounded("the timer's third fetch");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(image_input().await, Some(false));
    api.catalog.stop();
    assert_eq!(
        fake.seen().len(),
        3,
        "a turn does not fetch while a catalog is held"
    );
}

#[tokio::test]
async fn google_lists_the_models_its_key_can_chat_with_described_by_the_catalog_newest_first() {
    let fake = Fake::start().await;
    fake.on(CATALOG, Answer::json(200, &json!({"data": [
        {"id": "google/gemini-3.8-flash", "created": 300, "context_length": 1048576, "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["text"]}, "supported_parameters": ["tools", "reasoning"], "reasoning": {"mandatory": true, "supported_efforts": ["high", "medium", "low"], "default_effort": "medium"}},
        {"id": "google/gemini-2.5-flash", "created": 100, "context_length": 1048576, "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["text"]}, "supported_parameters": ["tools"]},
        {"id": "google/gemini-3.1-flash-image", "created": 200, "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["image", "text"]}, "supported_parameters": []},
    ]})));
    // Gemini's own model list, as models.list returns it: two pages, and
    // models that cannot chat beside the ones that can.
    fake.on("GET /generativelanguage.googleapis.com/v1beta/models?pageSize=1000", Answer::json(200, &json!({"models": [
        {"name": "models/gemini-2.5-flash", "displayName": "Gemini 2.5 Flash", "inputTokenLimit": 1048576, "supportedGenerationMethods": ["generateContent", "countTokens"]},
        {"name": "models/gemini-embedding-2", "displayName": "Gemini Embedding 2", "inputTokenLimit": 8192, "supportedGenerationMethods": ["embedContent"]},
    ], "nextPageToken": "page-2"})));
    fake.on("GET /generativelanguage.googleapis.com/v1beta/models?pageSize=1000&pageToken=page-2", Answer::json(200, &json!({"models": [
        {"name": "models/gemini-3.8-flash", "displayName": "Gemini 3.8 Flash", "inputTokenLimit": 1048576, "supportedGenerationMethods": ["generateContent"]},
        {"name": "models/gemini-3.1-flash-image", "displayName": "Nano Banana 2", "supportedGenerationMethods": ["generateContent"]},
        {"name": "models/gemini-3.8-live", "displayName": "Gemini 3.8 Live", "supportedGenerationMethods": ["bidiGenerateContent"]},
    ]})));
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::Google, "test-key"));
    let models = provider.models().await.unwrap();
    let pages: Vec<Seen> = fake
        .seen()
        .into_iter()
        .filter(|s| s.target.contains("pageSize"))
        .collect();
    assert_eq!(pages.len(), 2);
    for page in &pages {
        // Gemini's own API takes its key in this header; a Bearer key is refused there.
        assert_eq!(page.header("x-goog-api-key"), Some("test-key"));
        assert_eq!(page.header("authorization"), None);
    }
    let rows: Vec<(String, String, f64)> = models
        .iter()
        .map(|m| (m.id.clone(), m.name.clone(), m.created))
        .collect();
    assert_eq!(
        rows,
        [
            ("gemini-3.8-flash".into(), "Gemini 3.8 Flash".into(), 300.0),
            ("gemini-2.5-flash".into(), "Gemini 2.5 Flash".into(), 100.0)
        ]
    );
    let facts = &models[0].facts;
    assert_eq!(
        (
            facts.image_input,
            facts.tools,
            facts.efforts.clone(),
            facts.default_effort.clone(),
            facts.mandatory_reasoning,
            facts.context_window
        ),
        (
            Some(true),
            Some(true),
            vec!["low".to_string(), "medium".into(), "high".into()],
            Some("medium".to_string()),
            true,
            Some(Some(1_048_576.0))
        )
    );
    assert_eq!(
        provider
            .model_info("gemini-3.8-flash")
            .await
            .unwrap()
            .efforts,
        ["low", "medium", "high"]
    );
}

#[tokio::test]
async fn qwencloud_authenticates_its_native_catalog() {
    let fake = Fake::start().await;
    fake.on(
        CATALOG,
        Answer::json(
            200,
            &json!({"data": [
                {"id": "qwen/qwen4-max", "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["text"]}, "supported_parameters": ["tools", "reasoning"], "reasoning": {"mandatory": false, "supported_efforts": ["xhigh", "high", "low", "none"], "default_effort": "high"}, "context_length": 262144},
                {"id": "qwen/qwen-image-3.0", "architecture": {"input_modalities": ["text"], "output_modalities": ["image"]}, "supported_parameters": []},
            ]}),
        ),
    );
    fake.on(
        "GET /dashscope-intl.aliyuncs.com/compatible-mode/v1/models",
        Answer::json(
            200,
            &json!({"data": [
                {"id": "qwen4-max", "created": 200},
                {"id": "qwen-image-3.0", "created": 300},
            ]}),
        ),
    );
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::QwenCloud, "qwen-test-key"));
    let models = provider.models().await.unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["qwen4-max"]);
    assert_eq!(models[0].facts.efforts, ["none", "low", "high", "xhigh"]);
    assert_eq!(models[0].facts.default_effort.as_deref(), Some("high"));
    assert_eq!(models[0].facts.image_input, Some(true));
    assert_eq!(models[0].facts.tools, Some(true));
    let seen = fake
        .seen()
        .into_iter()
        .find(|s| s.target.contains("/compatible-mode/v1/models"))
        .unwrap();
    assert_eq!(seen.header("authorization"), Some("Bearer qwen-test-key"));
}

#[tokio::test]
async fn qwencloud_streams_thinking_and_tool_calls_then_replays_reasoning_with_tool_results_and_images()
 {
    let route = "POST /dashscope-intl.aliyuncs.com/compatible-mode/v1/chat/completions";
    let fake = Fake::start().await;
    fake.on(route, Answer::sse(&sse(&[
        json!({"choices": [{"delta": {"reasoning_content": "Inspect the shape."}}]}),
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call-build", "function": {"name": "build", "arguments": "{\"program\":"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"sample\"}"}}]}, "finish_reason": "tool_calls"}]}),
    ])));
    fake.on(
        route,
        Answer::sse(&sse(&[
            json!({"choices": [{"delta": {"content": "Verified."}, "finish_reason": "stop"}]}),
        ])),
    );
    let api = Api::new(fake.endpoints());
    let provider = api.provider(config(ProviderId::QwenCloud, "qwen-test-key"));
    let user = json!({"role": "user", "content": [{"type": "text", "text": "Build this"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,YWJj"}}]});
    let tool_list = json!([{"type": "function", "function": {"name": "build", "parameters": {"type": "object"}}}]);
    let (first, deltas) = complete(
        &*provider,
        &request(
            "qwen3.8-flash",
            Some("low"),
            messages(json!([user])),
            tools(tool_list.clone()),
        ),
    )
    .await;
    let first = first.unwrap();
    assert_eq!(first.reasoning.as_deref(), Some("Inspect the shape."));
    assert_eq!(first.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(
        serde_json::from_str::<Value>(&first.tool_calls[0].arguments).unwrap(),
        json!({"program": "sample"})
    );
    assert_eq!(deltas[0], Delta::Reasoning("Inspect the shape.".into()));
    assert!(matches!(&deltas[2], Delta::ToolCall { id, .. } if id == "call-build"));
    let body = fake.seen()[0].json();
    assert_eq!(body["reasoning_effort"], "low");
    assert!(body.get("thinking_budget").is_none());
    assert_eq!(body["messages"][0], user);
    assert_eq!(body["tools"], tool_list);
    let tool_result =
        json!({"role": "tool", "tool_call_id": "call-build", "content": "{\"ok\":true}"});
    let history = json!([user, Value::Object(first.to_json()), tool_result]);
    let (second, _) = complete(
        &*provider,
        &request("qwen3.8-flash", Some("none"), messages(history), Vec::new()),
    )
    .await;
    assert_eq!(second.unwrap().content, "Verified.");
    let body = fake.seen()[1].json();
    assert_eq!(body["enable_thinking"], false);
    assert!(body.get("reasoning_effort").is_none());
    assert_eq!(
        body["messages"][1]["reasoning_content"],
        "Inspect the shape."
    );
    assert!(body["messages"][1].get("reasoning").is_none());
    assert!(body["messages"][1].get("finish_reason").is_none());
    assert_eq!(body["messages"][2], tool_result);
}

#[test]
fn provider_names_inherited_from_object_prototype_are_unknown_providers() {
    for name in ["constructor", "toString", "__proto__"] {
        assert!(serde_json::from_value::<ProviderId>(Value::String(name.into())).is_err());
    }
}

/// Not one of today's tests: the sentences of a stream past its timeout
/// (`AbortSignal.timeout`) and of a connection that fails before its answer.
#[tokio::test]
async fn a_stream_past_its_timeout_and_a_refused_connection_read_as_nodes_fetch_does() {
    use crate::api::http::{self, Deadline, Request};
    let fake = Fake::start().await;
    fake.on(
        "GET /slow",
        Answer {
            status: 200,
            headers: Vec::new(),
            // Far past the deadline, so the deadline comes first however
            // slowly the machine runs.
            chunks: vec![Chunk::Text("data: {}\n\n".into()), Chunk::Wait(60_000)],
        },
    );
    let client = http::client();
    let deadline = Deadline::new(&CancellationToken::new(), Duration::from_millis(200));
    let url = format!("{}/slow", fake.origin);
    let mut answer = http::send(
        &client,
        Request {
            method: reqwest::Method::GET,
            url: &url,
            headers: Vec::new(),
            body: None,
        },
        &deadline,
    )
    .await
    .unwrap();
    let error = crate::api::sse::read(&mut answer, &mut |_| Ok(()))
        .await
        .unwrap_err();
    assert_eq!(error.message, "The operation was aborted due to timeout");
    assert!(!error.retryable);
    // A port nothing listens on: bound, then let go.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}/");
    let deadline = Deadline::new(&CancellationToken::new(), Duration::from_secs(10));
    let failed = http::send(
        &client,
        Request {
            method: reqwest::Method::GET,
            url: &url,
            headers: Vec::new(),
            body: None,
        },
        &deadline,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(failed.message(), "fetch failed");
    assert!(crate::retry::is_transient(failed.message(), None));
}
