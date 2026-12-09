use serde::Serialize;

/// Pagination info and the request id; fields without a value are left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Metadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_data: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_page: Option<u64>,
    /// Filled from `RequestIdLayer` when the response is sent; no need to set it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl Metadata {
    /// Fills every field; `total_page` is computed from `total_data` and `limit`.
    pub fn paginate(page: u32, limit: u32, total_data: u64) -> Self {
        let total_page = match limit {
            0 => 0,
            limit => total_data.div_ceil(u64::from(limit)),
        };

        Self {
            page: Some(page),
            limit: Some(limit),
            total_data: Some(total_data),
            total_page: Some(total_page),
            request_id: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paginate_rounds_total_page_up() {
        assert_eq!(Metadata::paginate(1, 10, 25).total_page, Some(3));
        assert_eq!(Metadata::paginate(1, 10, 20).total_page, Some(2));
        assert_eq!(Metadata::paginate(1, 10, 0).total_page, Some(0));
        assert_eq!(Metadata::paginate(1, 0, 5).total_page, Some(0));
    }
}
