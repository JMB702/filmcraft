//! The review page, rendered on the server. It works on its own (watch, read, post with a typed
//! timecode); the wasm module (`filmcraft-review-web`) adds its own transport, frame stepping, the
//! comment scrub bar, live comments and a layout that keeps the video and the composer in view.
//! Every piece of reviewer or project text goes through [`html_escape`].

use crate::model::{Comment, ShareRecord};
use crate::text::html_escape;
use crate::timing;

/// The stylesheet (`/assets/review.css`).
pub const CSS: &str = include_str!("review.css");

/// A short version tag for cache busting (FNV-1a of the bytes).
pub fn version_tag(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08x}", h >> 32)
}

/// What the page needs besides the share.
pub struct PageInput<'a> {
    pub share: &'a ShareRecord,
    pub comments: &'a [Comment],
    /// Ready renditions (names), smallest first.
    pub ready: &'a [String],
    /// The wasm assets when they are built in (`None`: no script).
    pub glue: Option<Boot<'a>>,
}

/// The versioned URLs of the wasm-bindgen glue and of the wasm module it starts. Both carry
/// their own version: a module fetched by its bare name could come from a browser's cache and
/// pair an old build with a new page (iOS Safari did, 2026-11-19: the new buttons were dead).
#[derive(Debug, Clone, Copy)]
pub struct Boot<'a> {
    pub glue: &'a str,
    pub module: &'a str,
}

/// The page's only script: the one call that starts the wasm module. A browser cannot start a
/// wasm module without it; everything else is Rust (a reviewed exception to "no handwritten
/// JavaScript", see docs/review-links.md). The page's CSP allows exactly this text by its hash.
pub fn boot_script(boot: Boot) -> String {
    format!("import init from \"{}\"; init({{ module_or_path: \"{}\" }});", boot.glue, boot.module)
}

/// The page a pairing link opens in the phone's browser: one button that hands the code to the
/// FilmCraft Review app. Opening the page uses nothing up, so a link preview can't spend the code.
pub fn pairing(base: &str, code: &str) -> String {
    let enc: String =
        base.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    let css_v = version_tag(CSS.as_bytes());
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"color-scheme\" content=\"dark\">\n<meta name=\"robots\" content=\"noindex, nofollow\">\n<title>Pair this iPhone · Review</title>\n\
         <link rel=\"stylesheet\" href=\"/assets/review.css?v={css_v}\">\n</head>\n<body class=\"pair\">\n<main>\n<h1>Pair this iPhone</h1>\n\
         <p>Open this on the iPhone that has FilmCraft Review. The link works once.</p>\n\
         <p><a class=\"pair-go\" href=\"filmcraftreview://pair?server={enc}&amp;code={}\">Open FilmCraft Review</a></p>\n</main>\n</body>\n</html>\n",
        html_escape(code)
    )
}

/// The page HTML.
pub fn render(p: &PageInput) -> String {
    let s = p.share;
    let rate = timing::rate(s.rate_num, s.rate_den);
    let tc = |frame: i64| match rate {
        Some(r) => timing::timecode(r, s.drop_frame, timing::tc_base(r, s.start_timecode, filmcraft_time::Tick(s.range_start)), frame),
        None => frame.to_string(),
    };
    let title = html_escape(&s.title);
    let n = p.comments.len();
    let count = crate::text::count_label(n, p.comments.iter().filter(|c| c.done).count());
    let css_v = version_tag(CSS.as_bytes());
    let mut h = String::with_capacity(8192 + n * 256);
    h.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    h.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover, interactive-widget=resizes-content\">\n");
    h.push_str("<meta name=\"color-scheme\" content=\"dark\">\n<meta name=\"theme-color\" content=\"#101113\">\n");
    h.push_str("<meta name=\"referrer\" content=\"no-referrer\">\n<meta name=\"robots\" content=\"noindex, nofollow\">\n<meta name=\"format-detection\" content=\"telephone=no\">\n");
    if p.ready.is_empty() {
        h.push_str("<meta http-equiv=\"refresh\" content=\"8\">\n");
    }
    h.push_str(&format!("<title>{title} · Review</title>\n<link rel=\"stylesheet\" href=\"/assets/review.css?v={css_v}\">\n"));
    if let Some(boot) = p.glue.filter(|b| !p.ready.is_empty() && is_asset_url(b.glue) && is_asset_url(b.module)) {
        h.push_str(&format!("<script type=\"module\">{}</script>\n", boot_script(boot)));
    }
    h.push_str("</head>\n<body>\n<header class=\"top\">\n<div class=\"title\">");
    h.push_str(&format!("<h1>{title}</h1><p class=\"sub\" id=\"count\">{count}</p></div>\n"));
    h.push_str("<button id=\"quality\" class=\"chip js\" type=\"button\" hidden aria-label=\"Video quality\">SD</button>\n</header>\n");
    h.push_str("<div class=\"scroller\" id=\"scroller\">\n");
    match p.ready.first() {
        Some(first) => {
            let first = html_escape(first);
            // the picture and its transport (`deck`) and the comments share one scroller in the
            // scripted upright page, where an upright video shrinks as the comments scroll;
            // everywhere else the two wrappers are `display: contents`
            h.push_str("<div class=\"deck\" id=\"deck\">\n<div class=\"stage\" id=\"stage\">\n");
            h.push_str(&format!(
                "<video id=\"video\" playsinline webkit-playsinline controls preload=\"metadata\" width=\"{}\" height=\"{}\" src=\"v/{first}.mp4?v={}#t=0.001\"></video>\n",
                s.width.max(1),
                s.height.max(1),
                s.revision
            ));
            h.push_str("</div>\n");
            // the scripted page's own transport, under the picture (the browser's controls cover it)
            h.push_str("<div class=\"scrub js\" id=\"scrub\" hidden>");
            h.push_str("<div class=\"track\" id=\"track\"><div class=\"fill\" id=\"fill\"></div><div class=\"ticks\" id=\"ticks\"></div><div class=\"head\" id=\"head\"></div></div>");
            h.push_str("<output id=\"tc\" class=\"tc\" aria-live=\"off\">--:--:--:--</output>");
            h.push_str("<button id=\"fs\" class=\"ic fs\" type=\"button\" aria-label=\"Full screen\"></button></div>\n");
            // the play row: thumb-sized, play in the middle
            h.push_str("<div class=\"tools js\" id=\"tools\" hidden>\n");
            h.push_str("<button id=\"skipback\" class=\"step\" type=\"button\" aria-label=\"Back 5 seconds\"><span aria-hidden=\"true\">«</span> 5s</button>\n");
            h.push_str("<button id=\"back\" class=\"step\" type=\"button\" aria-label=\"Back one frame\"><span aria-hidden=\"true\">‹</span> 1f</button>\n");
            h.push_str("<button id=\"play\" class=\"ic pp\" type=\"button\" aria-label=\"Play\"></button>\n");
            h.push_str("<button id=\"fwd\" class=\"step\" type=\"button\" aria-label=\"Forward one frame\">1f <span aria-hidden=\"true\">›</span></button>\n");
            h.push_str("<button id=\"skipfwd\" class=\"step\" type=\"button\" aria-label=\"Forward 5 seconds\">5s <span aria-hidden=\"true\">»</span></button>\n</div>\n</div>\n");
        }
        None => h.push_str("<div class=\"wait\" role=\"status\"><div class=\"spinner\" aria-hidden=\"true\"></div><p>Rendering the video…</p><p class=\"sub\">This page refreshes by itself.</p></div>\n"),
    }
    h.push_str("<main class=\"feed\">\n<ol id=\"list\" class=\"list\">\n");
    for c in p.comments {
        let id = html_escape(&c.id);
        h.push_str(&format!(
            "<li class=\"{}\" id=\"c-{id}\" data-frame=\"{}\"><div class=\"c-h\"><span class=\"who\">{}</span><a class=\"at\" href=\"#c-{id}\">{}</a></div><p class=\"txt\">{}</p>{}</li>\n",
            if c.done { "c done" } else { "c" },
            c.frame,
            html_escape(&c.author),
            html_escape(&tc(c.frame)),
            html_escape(&c.text),
            if c.done { format!("<p class=\"sub st\">{}</p>", html_escape(&crate::text::done_label(&c.done_by))) } else { String::new() }
        ));
    }
    h.push_str("</ol>\n");
    h.push_str(&format!(
        "<p id=\"empty\" class=\"empty\"{}>Pause on a frame and say what you see.</p>\n</main>\n</div>\n",
        if n == 0 { "" } else { " hidden" }
    ));
    if !p.ready.is_empty() {
        h.push_str("<form id=\"composer\" class=\"composer\" method=\"post\" action=\"comments\">\n");
        h.push_str("<div class=\"namerow\" id=\"namerow\"><input id=\"name\" name=\"name\" class=\"in\" placeholder=\"Your name\" maxlength=\"60\" autocomplete=\"name\" required enterkeyhint=\"next\"></div>\n");
        h.push_str("<input id=\"tcin\" name=\"tc\" class=\"in nojs\" placeholder=\"Timecode, e.g. 01:00:12:05\" inputmode=\"numeric\" autocomplete=\"off\">\n");
        h.push_str(
            "<div class=\"row\"><button id=\"at\" class=\"at-chip js\" type=\"button\" hidden aria-label=\"Comment time: go there\">--:--:--:--</button>",
        );
        h.push_str("<textarea id=\"text\" name=\"text\" class=\"in txtin\" rows=\"1\" maxlength=\"2000\" placeholder=\"Add a comment…\" required enterkeyhint=\"send\"></textarea>");
        h.push_str("<button id=\"send\" class=\"send\" type=\"submit\">Post</button></div>\n");
        h.push_str("<p id=\"status\" class=\"status\" role=\"status\" aria-live=\"polite\"></p>\n</form>\n");
        h.push_str("<dialog id=\"who\" class=\"sheet\"><form method=\"dialog\" id=\"whoform\"><h2>Who’s watching?</h2><p class=\"sub\">Your name goes with your comments. It is remembered on this device.</p>");
        h.push_str("<input id=\"whoname\" class=\"in\" placeholder=\"Your name\" maxlength=\"60\" autocomplete=\"name\" enterkeyhint=\"done\"><div class=\"sheet-b\"><button id=\"whook\" class=\"send\" type=\"submit\">Continue</button></div></form></dialog>\n");
    }
    h.push_str("</body>\n</html>\n");
    h
}

/// Whether `url` is one of our own asset URLs (`/assets/<name>?v=<hex>`), safe to put in the
/// script text as is.
fn is_asset_url(url: &str) -> bool {
    url.starts_with("/assets/") && url.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-?=".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share() -> ShareRecord {
        ShareRecord {
            format: crate::model::SHARE_FORMAT,
            id: "0123456789abcdef".into(),
            token: "ab".repeat(32),
            title: "<b>Cut</b> \"v3\"".into(),
            project: "/p".into(),
            sequence: 1,
            rate_num: 25,
            rate_den: 1,
            drop_frame: false,
            start_timecode: 90_000,
            range_start: 0,
            duration_frames: 250,
            width: 1920,
            height: 1080,
            renditions: vec![],
            created_unix: 0,
            expires_unix: None,
            revoked: false,
            revision: 0,
            submitted_unix: None,
            message: String::new(),
        }
    }

    #[test]
    fn reviewer_text_is_escaped_and_timecode_is_the_sequences() {
        let s = share();
        let c = vec![Comment {
            id: "c1".into(),
            author: "<img src=x onerror=alert(1)>".into(),
            text: "</p><script>x</script>".into(),
            frame: 30,
            at_unix: 0,
            done: true,
            done_by: "<i>Claude".into(),
            ..Default::default()
        }];
        let ready = vec!["small".to_string()];
        let html = render(&PageInput {
            share: &s,
            comments: &c,
            ready: &ready,
            glue: Some(Boot { glue: "/assets/review_web.js?v=1a2b", module: "/assets/review_web_bg.wasm?v=3c4d" }),
        });
        assert!(!html.contains("<script>x"));
        assert!(!html.contains("<img"));
        assert!(!html.contains("<b>Cut"));
        assert!(!html.contains("<i>Claude") && html.contains("Done · &lt;i&gt;Claude"));
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt;"));
        assert!(html.contains("01:00:01:05"));
        assert!(html.contains("playsinline"));
        assert!(html.contains("src=\"v/small.mp4?v=0#t=0.001\""));
        // one script: the bootstrap line, which the page's CSP allows by its hash
        // the module's URL carries its own version, so a cached older module is never paired
        // with this page
        assert!(html.contains(
            "<script type=\"module\">import init from \"/assets/review_web.js?v=1a2b\"; init({ module_or_path: \"/assets/review_web_bg.wasm?v=3c4d\" });</script>"
        ));
        assert_eq!(html.matches("<script").count(), 1);
        // a URL that is not our asset never reaches the script
        let bad = render(&PageInput {
            share: &s,
            comments: &c,
            ready: &ready,
            glue: Some(Boot { glue: "/assets/x.js\"; alert(1); \"", module: "/assets/m.wasm?v=1" }),
        });
        assert!(!bad.contains("<script"));
        let bad = render(&PageInput {
            share: &s,
            comments: &c,
            ready: &ready,
            glue: Some(Boot { glue: "/assets/x.js?v=1", module: "/assets/m.wasm\"); alert(1); (\"" }),
        });
        assert!(!bad.contains("<script"));
    }

    #[test]
    fn a_share_still_rendering_waits_and_refreshes() {
        let s = share();
        let html = render(&PageInput {
            share: &s,
            comments: &[],
            ready: &[],
            glue: Some(Boot { glue: "/assets/review_web.js?v=1", module: "/assets/review_web_bg.wasm?v=2" }),
        });
        assert!(html.contains("http-equiv=\"refresh\""));
        assert!(!html.contains("<video"));
        assert!(!html.contains("<form"));
        assert!(!html.contains("<script"));
    }
}
