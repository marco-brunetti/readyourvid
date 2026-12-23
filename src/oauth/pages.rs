//! Safe HTML pages for OAuth start and callback results.

/// Escape a value before placing it in HTML text or an attribute.
pub fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Render a minimal self-contained page with escaped text.
pub fn html_page(title: &str, message: &str) -> String {
    let title = escape_html(title);
    let message = escape_html(message);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title}</title><style>\
         :root{{color-scheme:light dark;--bg:#ffffff;--fg:#0f0f0f;--card:#f2f2f2}}\
         @media (prefers-color-scheme:dark){{:root{{--bg:#0f0f0f;--fg:#f1f1f1;--card:#272727}}}}\
         body{{margin:0;background:var(--bg);color:var(--fg);font-family:Roboto,Arial,\
         sans-serif;display:grid;min-height:100vh;place-items:center}}\
         main{{max-width:32rem;margin:1.5rem;padding:1.5rem;border-radius:1rem;\
         background:var(--card)}}h1{{font-size:1.25rem;margin:0 0 .75rem}}p{{margin:0;\
         line-height:1.5}}\
         </style></head><body><main><h1>{title}</h1><p>{message}</p></main></body></html>"
    )
}
