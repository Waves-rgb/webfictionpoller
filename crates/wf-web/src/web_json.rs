//! The JSON extractor of the API: the same as axum's, except that a body a
//! route cannot use is refused in the API's error envelope
//! (`{"error": {"code", "message", "details"}}`) instead of axum's plain
//! text. Clients then always have one error shape to parse.

use std::sync::Arc;

use axum::extract::{FromRequest, Request};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::ApiError;
use crate::state::WebState;

/// A JSON request body (and, as a response value, axum's own `Json`).
pub struct Json<T>(pub T);

impl<T> IntoResponse for Json<T>
where
    T: Serialize,
{
    fn into_response(self) -> Response {
        axum::Json(self.0).into_response()
    }
}

impl<T> FromRequest<Arc<WebState>> for Json<T>
where
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &Arc<WebState>) -> Result<Self, Self::Rejection> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(value)) => Ok(Self(value)),
            // The rejection says what is wrong with the body (syntax, a
            // missing field, a wrong type); it quotes the client's own
            // input and nothing of ours.
            Err(rejection) => Err(ApiError::invalid_input(format!("JSON body: {rejection}"))),
        }
    }
}
