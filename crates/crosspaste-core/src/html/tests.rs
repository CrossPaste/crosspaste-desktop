use super::*;

/// ksoup keeps a leading byte-order mark as a text node before the first block (checked
/// against Kotlin, `kotlin_pasteboard_golden.json` `html_bom`).
#[test]
fn a_leading_byte_order_mark_is_text() {
    assert_eq!(
        get_html_text("\u{FEFF}<p>bom</p>").as_deref(),
        Some("\u{FEFF}\nbom")
    );
}

#[test]
fn keeps_text_and_breaks_lines_at_br_and_p() {
    assert_eq!(
        get_html_text("<p>a <b>b</b></p><p>c<br>d</p>").as_deref(),
        Some("a b\nc\nd")
    );
}

#[test]
fn frameset_text_is_empty() {
    assert_eq!(
        get_html_text("<frameset><frame></frameset>").as_deref(),
        Some("")
    );
}

#[test]
fn deeply_nested_divs_and_noscript_use_linear_fallback_without_overflow() {
    let nested_divs = format!(
        "{}hello nested{}",
        "<div>".repeat(2_000),
        "</div>".repeat(2_000)
    );
    assert_eq!(get_html_text(&nested_divs).as_deref(), Some("hello nested"));
    assert_eq!(first_img_src(&nested_divs), None);
    assert!(!is_single_img_in_body(&nested_divs));

    let nested_noscript = format!(
        "<body><noscript>{}inside noscript{}</noscript></body>",
        "<div>".repeat(2_000),
        "</div>".repeat(2_000)
    );
    assert_eq!(
        get_html_text(&nested_noscript).as_deref(),
        Some("inside noscript")
    );
}

#[test]
fn oversized_html_fallback_strips_data_elements_breaks_lines_and_decodes_entities() {
    let filler = "a".repeat(MAX_HTML_PARSE_BYTES);
    let html = format!(
        "<p>{filler}</p><script>secret()</script><style>.x{{color:red}}</style>\
         <p>one &amp; two<br>three &lt;four&gt; &#65; &#x42;&nbsp;&quot;ok&quot;</p>"
    );
    let text = get_html_text(&html).expect("fallback text");
    assert!(text.contains(&filler));
    assert!(!text.contains("secret()"));
    assert!(!text.contains("color:red"));
    assert!(text.ends_with("one & two\nthree <four> A B\u{00A0}\"ok\""));
    assert_eq!(first_img_src(&html), None);
    assert!(!is_single_img_in_body(&html));
}

#[test]
fn fallback_handles_self_closing_non_void_tags_prose_lt_head_and_serialized_newlines() {
    // Non-void `<div/>` inside `<noscript>` stays open in HTML5 parsing (even after `<svg/>`,
    // `<math/>`, or `<svg><title/></svg>`), so it must trigger the linear fallback instead of
    // truncating text.
    for prefix in ["", "<svg/>", "<math/>", "<svg><title/></svg>"] {
        let noscript_self_closing = format!(
            "<body><noscript>{prefix}{}Summary</noscript></body>",
            "<div/>".repeat(514)
        );
        assert_eq!(
            get_html_text(&noscript_self_closing).as_deref(),
            Some("Summary"),
            "prefix={prefix:?}"
        );
    }

    // Inline SVG with many sibling self-closing `<path/>` children must stay on the normal
    // DOM path so entities decode and `first_img_src` still finds images.
    let svg_chart = format!(
        "<svg>{}</svg><p>Chart &copy; 2026</p><img src=\"picture.png\">",
        "<path d=\"M0 0L1 1\"/>".repeat(520)
    );
    assert!(svg_chart.len() < MAX_HTML_PARSE_BYTES);
    assert_eq!(get_html_text(&svg_chart).as_deref(), Some("Chart © 2026"));
    assert_eq!(first_img_src(&svg_chart).as_deref(), Some("picture.png"));

    // Serialized body HTML exceeding 512 KiB after inserting line markers must not double
    // newlines during fallback extraction.
    let repeated_br = "row<br>".repeat(66_000);
    assert!(repeated_br.len() < MAX_HTML_PARSE_BYTES);
    let br_text = get_html_text(&repeated_br).expect("fallback br text");
    assert_eq!(br_text.matches('\n').count(), 65_999);

    // Literal `<3` in oversized HTML must be preserved as prose instead of parsed as a tag.
    let comment = format!("<!--{}-->", "x".repeat(MAX_HTML_PARSE_BYTES));
    let prose_lt = format!("{comment}<p>I <3 Rust</p><p>Next</p>");
    assert_eq!(get_html_text(&prose_lt).as_deref(), Some("I <3 Rust\nNext"));

    // Explicit `<head>` metadata (e.g. `<title>`) must be excluded on document fallback.
    let doc_with_head = format!(
        "<html><head><title>Report</title><script>var s=\"</head>\";</script></head><body>{comment}Summary</body></html>"
    );
    assert_eq!(get_html_text(&doc_with_head).as_deref(), Some("Summary"));

    // Implicit `</head>` closed by the first non-metadata element or body text must preserve
    // all following content.
    let implicit_head_paras = format!(
        "<html><head><title>Report</title>{}</html>",
        "<p>Summary</p>".repeat(40_000)
    );
    assert!(implicit_head_paras.len() > MAX_HTML_PARSE_BYTES);
    let implicit_text = get_html_text(&implicit_head_paras).expect("implicit head text");
    assert_eq!(implicit_text.matches("Summary").count(), 40_000);
    assert!(!implicit_text.contains("Report"));

    let implicit_head_text =
        format!("<html><head><title>Report</title><meta charset='utf-8'>Leading {comment}Body");
    assert_eq!(
        get_html_text(&implicit_head_text).as_deref(),
        Some("Leading Body")
    );
}

#[test]
fn fallback_stays_linear_on_many_ampersands_and_unclosed_tags() {
    let amps = format!(
        "<!--{}-->{}",
        "x".repeat(MAX_HTML_PARSE_BYTES),
        "&".repeat(50_000)
    );
    let amps_text = get_html_text(&amps).expect("ampersand fallback");
    assert_eq!(amps_text.len(), 50_000);

    let unclosed = format!(
        "<!--{}-->hello {}",
        "x".repeat(MAX_HTML_PARSE_BYTES),
        "<div ".repeat(5_000)
    );
    let unclosed_text = get_html_text(&unclosed).expect("unclosed tag fallback");
    assert!(unclosed_text.starts_with("hello "));
}

#[test]
fn shallow_siblings_and_self_closing_foreign_roots_do_not_trigger_fallback() {
    let unclosed_list = format!(
        "<ul>{}</ul><p>Styled</p><img src=\"a.png\">",
        "<li>row".repeat(520)
    );
    assert!(!should_use_linear_fallback(&unclosed_list));
    assert_eq!(first_img_src(&unclosed_list).as_deref(), Some("a.png"));

    let unclosed_paras = format!("{}<img src=\"p.png\">", "<p>row".repeat(520));
    assert!(!should_use_linear_fallback(&unclosed_paras));
    assert_eq!(first_img_src(&unclosed_paras).as_deref(), Some("p.png"));

    let unclosed_table = format!(
        "<table>{}</table><img src=\"t.png\">",
        "<tr><td>a<td>b".repeat(520)
    );
    assert!(!should_use_linear_fallback(&unclosed_table));
    assert_eq!(first_img_src(&unclosed_table).as_deref(), Some("t.png"));

    for foreign_root in ["<svg/>", "<math/>"] {
        let siblings = format!("{}<p>Text</p><img src=\"f.png\">", foreign_root.repeat(520));
        assert!(!should_use_linear_fallback(&siblings), "{foreign_root}");
        assert_eq!(first_img_src(&siblings).as_deref(), Some("f.png"));
    }

    // Genuine nested structures and non-void `<div/>` must still trigger fallback.
    assert!(should_use_linear_fallback(&"<ul><li>".repeat(300)));
    assert!(should_use_linear_fallback(&"<li><section>".repeat(300)));
    assert!(should_use_linear_fallback(&"<div/>".repeat(514)));
}

#[test]
fn capture_fallback_skips_implicit_head_metadata_while_keeping_body_noscript() {
    let style_pad = format!("<style>/*{}*/</style>", "x".repeat(MAX_HTML_PARSE_BYTES));
    let doc_html = format!("<html><title>Report</title>{style_pad}<body>Summary</body></html>");
    assert_eq!(get_html_text(&doc_html).as_deref(), Some("Summary"));

    let fragment_html = format!("<title>Report</title>{style_pad}<p>Summary</p>");
    assert_eq!(get_html_text(&fragment_html).as_deref(), Some("Summary"));

    let body_noscript = format!(
        "<html><title>Report</title>{style_pad}<body><noscript>inside</noscript></body></html>"
    );
    assert_eq!(get_html_text(&body_noscript).as_deref(), Some("inside"));
}

#[test]
fn svg_foreign_object_and_breakout_preserve_enclosing_depth() {
    let nested_fo = format!(
        "{}Deep text{}",
        "<div><svg><foreignObject><div></div></foreignObject></svg>".repeat(600),
        "</div>".repeat(600)
    );
    assert!(should_use_linear_fallback(&nested_fo));
    let wrapped_noscript = format!("<body><noscript>{nested_fo}</noscript></body>");
    assert_eq!(
        get_html_text(&wrapped_noscript).as_deref(),
        Some("Deep text")
    );

    let shallow_fo = format!(
        "{}<img src=\"fo.png\">",
        "<svg><foreignObject><div>a</div></foreignObject></svg>".repeat(520)
    );
    assert!(!should_use_linear_fallback(&shallow_fo));
    assert_eq!(first_img_src(&shallow_fo).as_deref(), Some("fo.png"));

    let breakout_stray_close = "<div><svg><div></svg>".repeat(600);
    assert!(should_use_linear_fallback(&breakout_stray_close));
}

mod img_tests {
    use super::*;

    #[test]
    fn the_first_img_src() {
        assert_eq!(
            first_img_src("<p>x</p><img src=\"a/b.png\"><img src=\"c.png\">").as_deref(),
            Some("a/b.png")
        );
        assert_eq!(
            first_img_src(
                "<div><a href=\"x\"><IMG SRC='https://e.com/p.jpg?a=1&amp;b=2'></a></div>"
            )
            .as_deref(),
            Some("https://e.com/p.jpg?a=1&b=2")
        );
        assert_eq!(
            first_img_src("<img alt=x><img src=\"second.png\">").as_deref(),
            Some(""),
            "Kotlin checks only the first <img>, even when its src is missing"
        );
        assert_eq!(first_img_src("<img src=\"\">").as_deref(), Some(""));
        assert_eq!(first_img_src("<svg><image href=\"a.png\"/></svg>"), None);
        assert_eq!(first_img_src("<p>none</p>"), None);
        assert_eq!(first_img_src(""), None);
    }

    #[test]
    fn a_single_img_in_the_body() {
        assert!(is_single_img_in_body("<img src=\"a.png\">"));
        assert!(is_single_img_in_body(
            "<html><head><meta charset='utf-8'></head><body><!-- c --> text <IMG src=\"a.png\"> </body></html>"
        ));
        assert!(!is_single_img_in_body("<p><img src=\"a.png\"></p>"));
        assert!(!is_single_img_in_body("<img src=a><img src=b>"));
        assert!(!is_single_img_in_body("<img src=a><br>"));
        assert!(!is_single_img_in_body("<p>text</p>"));
        assert!(!is_single_img_in_body("<frameset><frame></frameset>"));
        assert!(!is_single_img_in_body(""));
    }

    #[test]
    fn image_only_html_wrapper_preserves_direct_text_and_detects_oversized_data_urls() {
        assert!(is_image_only_html_wrapper("<img src=\"a.png\">"));
        assert!(is_image_only_html_wrapper(
            "<meta charset='utf-8'><img src=\"https://example.com/a.png\" alt=\"a > b\"/>"
        ));
        assert!(is_image_only_html_wrapper(
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><style>img{}</style></head>\
             <body><!--StartFragment--><img src=\"https://example.com/a.png\"><!--EndFragment--></body></html>"
        ));
        assert!(is_image_only_html_wrapper(
            "<meta charset='utf-8'><style>img{max-width:100%}</style><img src=\"data:image/png;base64,AAAA\">"
        ));
        assert!(!is_image_only_html_wrapper(
            "<meta charset='utf-8'><style>img{}</style>caption<img src=\"a.png\">"
        ));

        // Oversized embedded data-URL single-image HTML (>512 KiB) must still be recognized.
        let large_data_img = format!(
            "<html><body><!--StartFragment--><img src=\"data:image/png;base64,{}\"><!--EndFragment--></body></html>",
            "A".repeat(MAX_HTML_PARSE_BYTES + 256 * 1024)
        );
        assert!(large_data_img.len() > MAX_HTML_PARSE_BYTES);
        assert!(is_image_only_html_wrapper(&large_data_img));

        // Direct text nodes or other elements around <img> are real HTML content, not wrappers.
        assert!(!is_image_only_html_wrapper("caption<img src=\"a.png\">"));
        assert!(!is_image_only_html_wrapper("<img src=\"a.png\">caption"));
        assert!(!is_image_only_html_wrapper(
            "<html><body><!-- c --> text <IMG src=\"a.png\"> </body></html>"
        ));
        assert!(!is_image_only_html_wrapper(
            "<p>caption</p><img src=\"a.png\">"
        ));
        assert!(!is_image_only_html_wrapper("<img src=a><img src=b>"));
        assert!(!is_image_only_html_wrapper("<img src=\"a.png\""));
        assert!(!is_image_only_html_wrapper(
            "<img src=\"a.png\"><!-- unclosed"
        ));
        assert!(!is_image_only_html_wrapper(""));
    }
}
