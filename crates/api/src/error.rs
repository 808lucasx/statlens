use thiserror::Error;

/// Problems with the API key itself, detected locally before any request is made.
#[derive(Debug, Error)]
pub enum ApiClientError {
    #[error("API key is empty")]
    EmptyKey,

    #[error("that doesn't look like a Hypixel API key (expected a UUID)")]
    MalformedKey,
}

/// Problems that happen while looking a player up.
#[derive(Debug, Clone, Error)]
pub enum FetchError {
    #[error("Hypixel rejected the API key (403)")]
    InvalidKey,

    #[error("rate limited, try again shortly")]
    RateLimited,

    #[error("HTTP {0}")]
    Http(u16),

    #[error("network: {0}")]
    Network(String),

    #[error("bad response: {0}")]
    Parse(String),

    #[error("Mojang: {0}")]
    Mojang(String),

    #[error("access token rejected by the StatLens server")]
    TokenRejected,

    #[error("server: {0}")]
    Server(String),
}
