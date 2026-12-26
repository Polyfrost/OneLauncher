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
    /// Retries after a 429 or 5xx answer
    pub max_throttle_retries: u32,
    /// Limit for all attempts and the body together, applied by
    /// [`RequestClient::send_as`](crate::RequestClient::send_as)
    pub total_timeout: Option<std::time::Duration>,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            use_semaphore: true,
            max_retries: 1,
            own_connection: false,
            max_throttle_retries: 6,
            total_timeout: None,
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

    pub fn with_throttle_retries(mut self, retries: u32) -> Self {
        self.max_throttle_retries = retries;
        self
    }

    pub fn with_total_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.total_timeout = Some(timeout);
        self
    }
}
