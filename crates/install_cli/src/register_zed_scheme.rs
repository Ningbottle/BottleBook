use gpui::{AsyncApp, actions};

const BOTTLEBOOK_URL_SCHEME: &str = "bottlebook";

actions!(
    cli,
    [
        /// Registers the bottlebook:// URL scheme handler.
        RegisterZedScheme
    ]
);

pub async fn register_zed_scheme(cx: &AsyncApp) -> anyhow::Result<()> {
    cx.update(|cx| cx.register_url_scheme(BOTTLEBOOK_URL_SCHEME))
        .await
}
