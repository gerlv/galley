use crate::types::Block;
use pulldown_cmark::{CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};
use std::{borrow::Cow, sync::LazyLock};

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
}

pub fn split(content: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut offset = 0;
    if let Some(end) = front_matter_end(content) {
        push(&mut blocks, content, "front_matter", 0, end);
        offset = end;
    }
    let mut nest = 0usize;
    let mut in_list = false;
    let parser = Parser::new_ext(&content[offset..], options()).into_offset_iter();
    for (event, range) in parser {
        let (s, e) = (range.start + offset, range.end + offset);
        match event {
            Event::Start(tag) => {
                if nest == 0 {
                    if matches!(tag, Tag::List(_)) {
                        in_list = true;
                    } else {
                        push(&mut blocks, content, kind(&tag), s, e);
                    }
                } else if nest == 1 && in_list && matches!(tag, Tag::Item) {
                    push(&mut blocks, content, "list_item", s, e);
                }
                nest += 1;
            }
            Event::End(_) => {
                nest = nest.saturating_sub(1);
                if nest == 0 {
                    in_list = false;
                }
            }
            Event::Rule if nest == 0 => push(&mut blocks, content, "thematic_break", s, e),
            _ => {}
        }
    }
    blocks
}

fn kind(tag: &Tag) -> &'static str {
    match tag {
        Tag::Paragraph => "paragraph",
        Tag::Heading { .. } => "heading",
        Tag::CodeBlock(_) => "code_block",
        Tag::Table(_) => "table",
        Tag::BlockQuote(_) => "block_quote",
        Tag::HtmlBlock => "html_block",
        Tag::FootnoteDefinition(_) => "footnote",
        _ => "other",
    }
}

fn front_matter_end(content: &str) -> Option<usize> {
    let first = content.split_inclusive('\n').next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut pos = first.len();
    for line in content[pos..].split_inclusive('\n') {
        pos += line.len();
        if line.trim_end() == "---" {
            return Some(pos);
        }
    }
    None
}

fn push(blocks: &mut Vec<Block>, content: &str, kind: &str, start: usize, end: usize) {
    let text = content[start..end].trim_end();
    if text.is_empty() {
        return;
    }
    blocks.push(Block {
        index: blocks.len(),
        kind: kind.into(),
        start,
        end: start + text.len(),
        text: text.to_string(),
    });
}

static DOCUMENT_SANITIZER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    let mut builder = sanitizer();
    builder.attribute_filter(|element, attribute, value| {
        let value = filter_attribute(element, attribute, value)?;
        // Keeps document ids from shadowing the ids the UI looks up.
        Some(match (attribute, value.strip_prefix('#')) {
            ("id" | "name", _) => format!("doc-{value}").into(),
            ("href", Some(target)) if !target.is_empty() => format!("#doc-{target}").into(),
            _ => value,
        })
    });
    builder
});

static COMMENT_SANITIZER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    let mut builder = sanitizer();
    builder.attribute_filter(|element, attribute, value| match attribute {
        "id" | "name" if !value.starts_with("comment-fn-") => None,
        _ => filter_attribute(element, attribute, value),
    });
    builder
});

fn sanitizer() -> ammonia::Builder<'static> {
    let mut builder = ammonia::Builder::default();
    builder
        .url_schemes(["http", "https", "mailto"].into())
        .add_generic_attributes(["id"])
        .add_tags(["input", "tfoot"])
        .add_tag_attributes("input", ["checked"])
        .set_tag_attribute_value("input", "type", "checkbox")
        .set_tag_attribute_value("input", "disabled", "")
        .add_tag_attributes("a", ["name"])
        .add_tag_attributes("details", ["open"])
        .add_tag_attributes("code", ["class"])
        .add_tag_attributes("sup", ["class"])
        .add_tag_attributes("div", ["class"])
        .add_tag_attributes("th", ["style"])
        .add_tag_attributes("td", ["style"]);
    for tag in ["div", "p", "h1", "h2", "h3", "h4", "h5", "h6"] {
        builder.add_tag_attributes(tag, ["align"]);
    }
    builder
}

fn filter_attribute<'a>(element: &str, attribute: &str, value: &'a str) -> Option<Cow<'a, str>> {
    let keep = match attribute {
        "class" if element == "code" => {
            value.starts_with("language-") && !value.contains(char::is_whitespace)
        }
        "class" => matches!(
            value,
            "footnote-reference" | "footnote-definition" | "footnote-definition-label"
        ),
        "style" => matches!(
            value,
            "text-align: left" | "text-align: center" | "text-align: right"
        ),
        _ => true,
    };
    keep.then(|| value.into())
}

pub fn render(text: &str) -> String {
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, Parser::new_ext(text, options()));
    DOCUMENT_SANITIZER.clean(&out).to_string()
}

pub fn render_comment(text: &str) -> String {
    let events = Parser::new_ext(text, options()).map(|event| match event {
        Event::Html(s) | Event::InlineHtml(s) => Event::Text(s),
        Event::Start(Tag::HtmlBlock) => Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)),
        Event::End(TagEnd::HtmlBlock) => Event::End(TagEnd::CodeBlock),
        Event::SoftBreak => Event::HardBreak,
        Event::Start(Tag::FootnoteDefinition(name)) => {
            Event::Start(Tag::FootnoteDefinition(format!("comment-fn-{name}").into()))
        }
        Event::FootnoteReference(name) => {
            Event::FootnoteReference(format!("comment-fn-{name}").into())
        }
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Link {
            link_type,
            dest_url: safe_url(dest_url),
            title,
            id,
        }),
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Image {
            link_type,
            dest_url: safe_url(dest_url),
            title,
            id,
        }),
        other => other,
    });
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events);
    COMMENT_SANITIZER.clean(&out).to_string()
}

fn safe_url(url: CowStr) -> CowStr {
    // Browsers ignore tabs, newlines and leading controls when reading a scheme.
    let compact: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect::<String>()
        .to_ascii_lowercase();
    match compact.find([':', '/', '?', '#']) {
        Some(i) if compact[i..].starts_with(':') => {
            if matches!(&compact[..i], "http" | "https" | "mailto") {
                url
            } else {
                "#".into()
            }
        }
        _ => url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(bs: &[Block]) -> Vec<&str> {
        bs.iter().map(|b| b.kind.as_str()).collect()
    }

    fn roundtrip(content: &str, bs: &[Block]) {
        for (i, b) in bs.iter().enumerate() {
            assert_eq!(b.index, i);
            assert_eq!(&content[b.start..b.end], b.text);
            assert_eq!(b.text, b.text.trim_end());
        }
    }

    #[test]
    fn headings_and_paragraphs() {
        let c = "# Title\n\nFirst para\nstill first.\n\n## Sub\n\nSecond.\n";
        let bs = split(c);
        assert_eq!(kinds(&bs), ["heading", "paragraph", "heading", "paragraph"]);
        assert_eq!(bs[1].text, "First para\nstill first.");
        roundtrip(c, &bs);
    }

    #[test]
    fn each_list_item_is_a_block() {
        let c = "Intro\n\n- one\n- two\n  - nested a\n  - nested b\n- three\n\nOutro\n";
        let bs = split(c);
        assert_eq!(
            kinds(&bs),
            [
                "paragraph",
                "list_item",
                "list_item",
                "list_item",
                "paragraph"
            ]
        );
        assert_eq!(bs[2].text, "- two\n  - nested a\n  - nested b");
        roundtrip(c, &bs);
    }

    #[test]
    fn ordered_list_items() {
        let c = "1. a\n2. b\n";
        let bs = split(c);
        assert_eq!(kinds(&bs), ["list_item", "list_item"]);
        roundtrip(c, &bs);
    }

    #[test]
    fn fenced_code_with_blank_lines_is_one_block() {
        let c = "```rust\nfn a() {}\n\n\nfn b() {}\n```\n\nafter\n";
        let bs = split(c);
        assert_eq!(kinds(&bs), ["code_block", "paragraph"]);
        assert!(bs[0].text.ends_with("```"));
        roundtrip(c, &bs);
    }

    #[test]
    fn indented_code_block() {
        let c = "para\n\n    code line\n\nnext\n";
        assert_eq!(kinds(&split(c)), ["paragraph", "code_block", "paragraph"]);
    }

    #[test]
    fn table_is_one_block() {
        let c = "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\ntext\n";
        let bs = split(c);
        assert_eq!(kinds(&bs), ["table", "paragraph"]);
        roundtrip(c, &bs);
    }

    #[test]
    fn blockquote_with_paragraphs_is_one_block() {
        let c = "> one\n>\n> two\n\nafter\n";
        let bs = split(c);
        assert_eq!(kinds(&bs), ["block_quote", "paragraph"]);
        assert_eq!(bs[0].text, "> one\n>\n> two");
    }

    #[test]
    fn thematic_break_and_html() {
        let c = "a\n\n---\n\n<div>\nhi\n</div>\n\nb\n";
        let bs = split(c);
        assert_eq!(
            kinds(&bs),
            ["paragraph", "thematic_break", "html_block", "paragraph"]
        );
        roundtrip(c, &bs);
    }

    #[test]
    fn front_matter() {
        let c = "---\ntitle: x\n---\n\n# H\n\ntext\n";
        let bs = split(c);
        assert_eq!(kinds(&bs), ["front_matter", "heading", "paragraph"]);
        assert_eq!(bs[0].text, "---\ntitle: x\n---");
        roundtrip(c, &bs);
    }

    #[test]
    fn leading_rule_without_close_is_not_front_matter() {
        let bs = split("---\n\ntext\n");
        assert_eq!(kinds(&bs), ["thematic_break", "paragraph"]);
    }

    #[test]
    fn crlf_input() {
        let c = "# T\r\n\r\npara one\r\nline two\r\n\r\n- a\r\n- b\r\n";
        let bs = split(c);
        assert_eq!(
            kinds(&bs),
            ["heading", "paragraph", "list_item", "list_item"]
        );
        assert_eq!(bs[1].text, "para one\r\nline two");
        roundtrip(c, &bs);
    }

    #[test]
    fn empty_input() {
        assert!(split("").is_empty());
        assert!(split("\n\n  \n").is_empty());
    }

    #[test]
    fn offsets_roundtrip_with_multibyte() {
        let c = "# Héllo ✓\n\nпривет мир\n\n- ñ\n- 日本\n\n> q\n";
        let bs = split(c);
        assert_eq!(bs.len(), 5);
        roundtrip(c, &bs);
    }

    #[test]
    fn render_html() {
        assert_eq!(render("**b**"), "<p><strong>b</strong></p>\n");
        assert!(render("| a |\n|---|\n| 1 |").contains("<table>"));
        assert!(render("~~x~~").contains("<del>x</del>"));
    }

    #[test]
    fn render_strips_active_content() {
        for body in [
            "<script>alert(1)</script>",
            "hi <script>alert(1)</script> there",
            "<style>body { display: none }</style>",
            "<iframe src=\"http://a.test\"></iframe>",
            "<object data=x></object><embed src=x>",
            "<form action=x><button formaction=x>go</button></form>",
            "<svg onload=alert(1)><script>alert(1)</script></svg>",
            "<img src=a.png onerror=alert(1)>",
            "<div onClick=\"alert(1)\">x</div>",
            "<p style=\"position:fixed\">x</p>",
            "<table><tr><td style=\"position:fixed;inset:0\">x</td></tr></table>",
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "<a href=\"javascript:alert(1)\">x</a>",
            "<a href=\" JAVA&#9;SCRIPT:alert(1)\">x</a>",
            "<a href=\"vbscript:x\">x</a>",
            "![x](data:image/png;base64,AA)",
            "<span class=\"pin\">x</span><div class=\"popover\">y</div>",
        ] {
            let html = render(body).to_ascii_lowercase();
            for bad in [
                "<script",
                "<style",
                "<iframe",
                "<object",
                "<embed",
                "<form",
                "<button",
                "<svg",
                "onerror",
                "onclick",
                "onload",
                "alert(1)\"",
                "style=",
                "script:",
                "data:",
                "class=",
            ] {
                assert!(!html.contains(bad), "{body:?} -> {html}");
            }
        }
    }

    #[test]
    fn render_keeps_safe_html() {
        let html =
            render("<details open><summary>s</summary><kbd>k</kbd><sub>2</sub><br></details>");
        for tag in ["<details open", "<summary>", "<kbd>", "<sub>", "<br>"] {
            assert!(html.contains(tag), "{html}");
        }
        let html = render("<img src=\"a.png\" width=\"100\">");
        assert!(html.contains("src=\"a.png\"") && html.contains("width=\"100\""));
        assert!(render("```rust\nlet a;\n```").contains("<code class=\"language-rust\">"));
        assert!(render("[x](docs/a.md)").contains("href=\"docs/a.md\""));
        assert!(render("[x](mailto:a@a.test)").contains("href=\"mailto:a@a.test\""));
    }

    #[test]
    fn render_keeps_table_alignment() {
        let html = render("| a | b | c |\n|:--|:-:|--:|\n| 1 | 2 | 3 |");
        for side in ["left", "center", "right"] {
            assert!(
                html.contains(&format!("style=\"text-align: {side}\"")),
                "{html}"
            );
        }
    }

    #[test]
    fn render_task_lists_are_inert_checkboxes() {
        let html = render("- [x] a");
        for attr in ["type=\"checkbox\"", "disabled=\"\"", "checked=\"\""] {
            assert!(html.contains(attr), "{html}");
        }
        let html = render("<input type=\"password\" autofocus>");
        assert!(
            html.contains("type=\"checkbox\"") && html.contains("disabled"),
            "{html}"
        );
        assert!(
            !html.contains("password") && !html.contains("autofocus"),
            "{html}"
        );
    }

    #[test]
    fn render_namespaces_ids_and_anchors() {
        let html = render("a[^toast]\n\n[^toast]: b");
        assert!(html.contains("class=\"footnote-reference\""), "{html}");
        assert!(html.contains("class=\"footnote-definition\""), "{html}");
        assert!(html.contains("href=\"#doc-toast\""), "{html}");
        assert!(html.contains("id=\"doc-toast\""), "{html}");
        let html = render("<h2 id=\"panel\">P</h2>\n<a name=\"n\"></a>\n\n[x](#panel)");
        for attr in ["id=\"doc-panel\"", "name=\"doc-n\"", "href=\"#doc-panel\""] {
            assert!(html.contains(attr), "{html}");
        }
    }

    #[test]
    fn comment_renders_markdown() {
        assert_eq!(render_comment("**b**"), "<p><strong>b</strong></p>\n");
        assert!(render_comment("```\nlet a;\n```").contains("<pre><code>let a;"));
        assert!(render_comment("one\ntwo").contains("<br>"));
    }

    #[test]
    fn comment_escapes_raw_html() {
        for body in [
            "<script>alert(1)</script>",
            "hi <script>alert(1)</script> there",
            "a <img src=x onerror=alert(1)>",
            "> <iframe src=x>",
        ] {
            let html = render_comment(body);
            assert!(html.contains("&lt;"), "{html}");
            for tag in ["<script", "<img", "<iframe"] {
                assert!(!html.contains(tag), "{html}");
            }
        }
    }

    #[test]
    fn comment_neutralizes_unsafe_urls() {
        for body in [
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "[x](<  javascript:alert(1)>)",
            "[x](java&#9;script:alert(1))",
            "[x](&#1;javascript:alert(1))",
            "[x](&#106;avascript:alert(1))",
            "[x](vbscript:msgbox)",
            "<javascript:alert(1)>",
            "[x][r]\n\n[r]: data:text/html,hi",
        ] {
            let html = render_comment(body);
            assert!(html.contains("href=\"#\""), "{body:?} -> {html}");
        }
        assert!(render_comment("![x](data:image/png;base64,AA)").contains("src=\"#\""));
    }

    #[test]
    fn comment_footnote_ids_are_namespaced() {
        let html = render_comment("a[^popover]\n\n[^popover]: b");
        assert!(html.contains("id=\"comment-fn-popover\""), "{html}");
        assert!(html.contains("href=\"#comment-fn-popover\""), "{html}");
        assert!(!html.contains("id=\"popover\""), "{html}");
    }

    #[test]
    fn comment_keeps_safe_urls() {
        for url in [
            "http://a.test/x",
            "HTTPS://a.test",
            "mailto:a@a.test",
            "docs/a.md",
            "/a?t=1:2",
            "#sec:1",
        ] {
            let html = render_comment(&format!("[x]({url})"));
            assert!(html.contains(&format!("href=\"{url}\"")), "{html}");
        }
    }
}
