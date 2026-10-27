use axum::{
    extract::Request,
    http::{StatusCode, header::AUTHORIZATION},
    middleware::Next,
    response::Response,
};
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use uuid::Uuid;

/// Verified identity extracted from the Supabase JWT, injected into request
/// extensions for downstream handlers. Not present when AUTH_BYPASS=true.
#[derive(Debug, Clone)]
pub struct AuthUser {
    /// Supabase auth UUID — matches `public.user.user_id`.
    pub user_id: Uuid,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[allow(dead_code)]
    exp: usize,
}

/// Axum middleware that validates a Supabase JWT on every protected route.
///
/// Set `AUTH_BYPASS=true` in `.env` to skip all checks (local dev only).
/// In that case no `AuthUser` extension is inserted, and permission checks
/// in handlers are skipped automatically.
pub async fn require_auth(mut request: Request, next: Next) -> Result<Response, StatusCode> {
    if std::env::var("AUTH_BYPASS").as_deref() == Ok("true") {
        return Ok(next.run(request).await);
    }

    let token = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;

    let secret = std::env::var("SUPABASE_JWT_SECRET")
        .map_err(|_| {
            tracing::error!("SUPABASE_JWT_SECRET is not set");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;

    let token_data = decode::<Claims>(token, &DecodingKey::from_secret(secret.as_bytes()), &validation)
        .map_err(|e| {
            tracing::warn!(error = %e, "JWT validation failed");
            StatusCode::UNAUTHORIZED
        })?;

    let user_id = Uuid::parse_str(&token_data.claims.sub)
        .map_err(|_| {
            tracing::warn!(sub = %token_data.claims.sub, "JWT sub is not a valid UUID");
            StatusCode::UNAUTHORIZED
        })?;

    request.extensions_mut().insert(AuthUser { user_id });

    Ok(next.run(request).await)
}
