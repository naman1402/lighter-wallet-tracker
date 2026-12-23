use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::data::lighter;
use crate::tracker;

#[derive(Debug, thiserror::Error)]
pub(super) enum ApiError {
    #[error(transparent)]
    Tracker(#[from] tracker::Error),
    #[error(transparent)]
    Lighter(#[from] lighter::Error),
    #[error(transparent)]
    Query(#[from] QueryRejection),
    #[error("wallet accounts are not known yet, retry shortly")]
    Unresolved,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Query(_)
            | Self::Tracker(tracker::Error::InvalidAddress)
            | Self::Lighter(lighter::Error::InvalidTimeRange) => StatusCode::BAD_REQUEST,
            Self::Tracker(tracker::Error::NotSubscribed) => StatusCode::NOT_FOUND,
            Self::Tracker(tracker::Error::TooManyWallets) => StatusCode::CONFLICT,
            Self::Tracker(tracker::Error::Stopped) | Self::Unresolved => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            Self::Lighter(_) => StatusCode::BAD_GATEWAY,
        };
        (status, Json(json!({ "error": self.to_string() }))).into_response()
    }
}
