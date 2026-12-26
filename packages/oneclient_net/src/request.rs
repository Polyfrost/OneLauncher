#[derive(Debug)]
pub struct HttpRequest {
    pub request: reqwest::Request,
    pub options: RequestOptions,
}

impl From<reqwest::Request> for HttpRequest {
    fn from(value: reqwest::Request) -> Self {
        Self {
            request: value,
            options: RequestOptions::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RequestOptions {
    pub use_semaphore: bool,
    pub max_retries: usize,
    pub own_connection: bool,
    /// Never reuses a pooled connection
    pub fresh_connection: bool,
    /// Fails with [`crate::RequestError::HeadersStalled`] when the response
    /// headers take longer, without retrying
    pub header_timeout: Option<std::time::Duration>,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            use_semaphore: true,
            max_retries: 1,
            own_connection: false,
            fresh_connection: false,
            header_timeout: None,
        }
    }
}

impl RequestOptions {
    pub fn use_semaphore(mut self, should_use: bool) -> Self {
        self.use_semaphore = should_use;
        self
    }

    pub fn with_retries(mut self, retries: usize) -> Self {
        self.max_retries = retries;
        self
    }

    pub fn own_connection(mut self, own: bool) -> Self {
        self.own_connection = own;
        self
    }

    pub fn fresh_connection(mut self, fresh: bool) -> Self {
        self.fresh_connection = fresh;
        self
    }
}
