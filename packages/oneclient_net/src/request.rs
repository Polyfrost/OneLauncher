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
    pub max_retries: usize,
    pub own_connection: bool,
    pub has_fallback: bool,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            max_retries: 1,
            own_connection: false,
            has_fallback: false,
        }
    }
}

impl RequestOptions {
    pub fn own_connection(mut self, own: bool) -> Self {
        self.own_connection = own;
        self
    }

    pub fn has_fallback(mut self, has_fallback: bool) -> Self {
        self.has_fallback = has_fallback;
        self
    }
}
