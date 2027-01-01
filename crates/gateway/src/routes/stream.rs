use super::*;

/// Response header, present only on translated responses, reporting how
/// many unknown/unmappable fields were dropped. Streaming responses carry
/// the request-translation count (the stream count is only known at the
/// end of the stream, after headers are sent); non-streaming responses
/// carry the request-plus-response total.
pub(crate) const DROPPED_FIELDS_HEADER: &str = "x-wefton-dropped-fields";

enum StreamTranslator {
    Direct(DirectStreamGate),
    AnthropicToOpenAi(AnthropicToOpenAiStream),
    OpenAiToAnthropic(OpenAiToAnthropicStream),
}

/// The answer shape a direct stream's frames must have: the responses
/// route speaks typed answer events, Anthropic speaks message events,
/// everything else speaks chat-completion chunks.
fn direct_shape(operation: &str, client_api: ApiFormat) -> AnswerShape {
    if operation == "responses" {
        AnswerShape::Responses
    } else if client_api == ApiFormat::Anthropic {
        AnswerShape::Anthropic
    } else {
        AnswerShape::Chat
    }
}

/// The answer shape a non-stream 200 body must have, judged in the
/// upstream's own format: chat routes expect chat chunks from OpenAI
/// upstreams and messages from Anthropic ones, and vice versa.
pub(super) fn body_shape(spec: &EndpointSpec, upstream_api: ApiFormat) -> AnswerShape {
    match spec.path {
        "chat/completions" | "completions" => match upstream_api {
            ApiFormat::Openai => AnswerShape::Chat,
            ApiFormat::Anthropic => AnswerShape::Anthropic,
        },
        "messages" => match upstream_api {
            ApiFormat::Anthropic => AnswerShape::Anthropic,
            ApiFormat::Openai => AnswerShape::Chat,
        },
        "responses" => AnswerShape::Responses,
        _ => AnswerShape::Other,
    }
}

impl StreamTranslator {
    fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        match self {
            StreamTranslator::Direct(t) => t.feed(chunk),
            StreamTranslator::AnthropicToOpenAi(t) => t.feed(chunk),
            StreamTranslator::OpenAiToAnthropic(t) => t.feed(chunk),
        }
    }

    fn finish(&mut self) -> Vec<u8> {
        match self {
            StreamTranslator::Direct(t) => t.finish(),
            StreamTranslator::AnthropicToOpenAi(t) => t.finish(),
            StreamTranslator::OpenAiToAnthropic(t) => t.finish(),
        }
    }

    fn dropped_fields(&self) -> u64 {
        match self {
            StreamTranslator::Direct(t) => t.dropped_fields(),
            StreamTranslator::AnthropicToOpenAi(t) => t.dropped_fields(),
            StreamTranslator::OpenAiToAnthropic(t) => t.dropped_fields(),
        }
    }

    fn saw_error(&self) -> bool {
        match self {
            StreamTranslator::Direct(t) => t.saw_error(),
            StreamTranslator::AnthropicToOpenAi(t) => t.saw_error(),
            StreamTranslator::OpenAiToAnthropic(t) => t.saw_error(),
        }
    }

    fn local_busy(&self) -> bool {
        match self {
            StreamTranslator::Direct(t) => t.local_busy(),
            StreamTranslator::AnthropicToOpenAi(t) => t.local_busy(),
            StreamTranslator::OpenAiToAnthropic(t) => t.local_busy(),
        }
    }

    fn close_upstream(&self) -> bool {
        match self {
            StreamTranslator::Direct(t) => t.close_upstream(),
            StreamTranslator::AnthropicToOpenAi(t) => t.close_upstream(),
            StreamTranslator::OpenAiToAnthropic(t) => t.close_upstream(),
        }
    }
}

/// Channel send bounded by the shared request deadline: returns false when
/// the downstream stalled past the budget, so backpressure never parks the
/// worker past the request it serves.
async fn send_bounded(
    tx: &tokio::sync::mpsc::Sender<Result<Bytes, Box<dyn std::error::Error + Send + Sync>>>,
    item: Result<Bytes, Box<dyn std::error::Error + Send + Sync>>,
    deadline: Instant,
) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return false;
    }
    matches!(
        tokio::time::timeout(remaining, tx.send(item)).await,
        Ok(Ok(()))
    )
}

include!("stream/forward.rs");
