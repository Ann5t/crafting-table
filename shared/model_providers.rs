pub(crate) const COMPATIBLE_API: &str = "compatible_api";
pub(crate) const ANTHROPIC_MESSAGES: &str = "anthropic_messages";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    NativeKey,
    Subscription,
    Anthropic,
    Compatible(Option<&'static str>),
}

pub(crate) struct Provider {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) route: Route,
}

pub(crate) const PROVIDERS: &[Provider] = &[
    Provider {
        id: "deepseek",
        name: "DeepSeek",
        route: Route::NativeKey,
    },
    Provider {
        id: "minimax",
        name: "MiniMax",
        route: Route::NativeKey,
    },
    Provider {
        id: "codex",
        name: "Codex 订阅",
        route: Route::Subscription,
    },
    Provider {
        id: "openai",
        name: "OpenAI API",
        route: Route::Compatible(Some("https://api.openai.com/v1")),
    },
    Provider {
        id: "openrouter",
        name: "OpenRouter",
        route: Route::Compatible(Some("https://openrouter.ai/api/v1")),
    },
    Provider {
        id: "gemini",
        name: "Gemini",
        route: Route::Compatible(Some(
            "https://generativelanguage.googleapis.com/v1beta/openai",
        )),
    },
    Provider {
        id: "qwen",
        name: "通义千问（百炼）",
        route: Route::Compatible(Some("https://dashscope.aliyuncs.com/compatible-mode/v1")),
    },
    Provider {
        id: "kimi",
        name: "Kimi",
        route: Route::Compatible(Some("https://api.moonshot.cn/v1")),
    },
    Provider {
        id: "glm",
        name: "智谱",
        route: Route::Compatible(Some("https://open.bigmodel.cn/api/paas/v4")),
    },
    Provider {
        id: "xai",
        name: "xAI Grok",
        route: Route::Compatible(Some("https://api.x.ai/v1")),
    },
    Provider {
        id: "custom",
        name: "自定义 API",
        route: Route::Compatible(None),
    },
    Provider {
        id: "anthropic",
        name: "Anthropic",
        route: Route::Anthropic,
    },
];

pub(crate) fn get(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|provider| provider.id == id)
}
