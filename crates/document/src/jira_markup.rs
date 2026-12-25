//! Jira Wiki 标记生成与中文安全行内修饰符转义（移植并增强自 Swift 版 `NWZRich/JiraMarkup.swift`）。
//!
//! Jira Server/DC 解析 `*粗体*` 等行内标记时要求两侧不能紧邻字母、数字或汉字；
//! 当修饰符紧邻中文/字母/数字时，必须升级为 `{*}粗体{*}` 花括号形式才能正确渲染。

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

const OPEN: char = '\u{e000}';
const CLOSE: char = '\u{e001}';

fn wrap_single_line(mark: &str, text: &str) -> String {
    let core = text.trim();
    if core.is_empty() {
        return text.to_string();
    }
    let lead_len = text.len() - text.trim_start().len();
    let trail_len = text.len() - text.trim_end().len();
    let leading = &text[..lead_len];
    let trailing = &text[text.len() - trail_len..];
    format!("{leading}{OPEN}{mark}{OPEN}{core}{CLOSE}{mark}{CLOSE}{trailing}")
}

/// 用内部哨兵包裹待解析的 Jira 行内修饰符（如 `*`、`_`、`+`、`-`、`^`、`~`、`{{`）。
/// 若内容跨越多行，按非空行分别包裹，避免 Jira 行内标记跨行失效。
pub fn wrap_inline_mark(mark: &str, text: &str) -> String {
    if text.trim().is_empty() {
        return text.to_string();
    }
    if !text.contains('\n') {
        return wrap_single_line(mark, text);
    }
    text.split('\n')
        .map(|line| wrap_single_line(mark, line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Jira Server 词边界：仅 ASCII 空白与 ASCII 标点允许省略花括号；
/// 汉字、字母、数字、全角中文标点（`（` `）` `，` `：` `。` 等）、NBSP 与 Emoji 均需升级为 `{*}`/`{{{}}}`。
fn needs_braces_adjacent(ch: char) -> bool {
    !ch.is_ascii_whitespace() && !ch.is_ascii_punctuation()
}

/// 根据两侧紧邻的可见字符，将哨兵包裹的修饰符自动解析为普通标记或 `{mark}` 花括号形式。
pub fn resolve_inline_marks(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    while let Some(start) = chars.iter().position(|&c| c == OPEN) {
        let Some(rel_end) = chars[start + 1..].iter().position(|&c| c == OPEN) else {
            break;
        };
        let end = start + 1 + rel_end;
        let mark: String = chars[start + 1..end].iter().collect();
        let open_token: Vec<char> = chars[start..=end].to_vec();
        let close_token: Vec<char> = std::iter::once(CLOSE)
            .chain(mark.chars())
            .chain(std::iter::once(CLOSE))
            .collect();

        let mut depth = 0usize;
        let mut closing = None;
        let mut idx = end + 1;
        while idx < chars.len() {
            if matches_slice(&chars, &open_token, idx) {
                depth += 1;
                idx += open_token.len();
            } else if matches_slice(&chars, &close_token, idx) {
                if depth == 0 {
                    closing = Some(idx);
                    break;
                }
                depth -= 1;
                idx += close_token.len();
            } else {
                idx += 1;
            }
        }

        let Some(close_pos) = closing else {
            chars.drain(start..=end);
            continue;
        };

        let before = first_visible(chars[..start].iter().rev().copied());
        let after = first_visible(chars[close_pos + close_token.len()..].iter().copied());
        let needs_braces =
            before.is_some_and(needs_braces_adjacent) || after.is_some_and(needs_braces_adjacent);
        let right = if mark == "{{" { "}}" } else { mark.as_str() };
        let open_rep: Vec<char> = if needs_braces {
            format!("{{{mark}}}")
        } else {
            mark.clone()
        }
        .chars()
        .collect();
        let close_rep: Vec<char> = if needs_braces {
            format!("{{{right}}}")
        } else {
            right.to_string()
        }
        .chars()
        .collect();

        chars.splice(close_pos..close_pos + close_token.len(), close_rep);
        chars.splice(start..=end, open_rep);
    }

    chars
        .into_iter()
        .filter(|&c| c != OPEN && c != CLOSE)
        .collect()
}

fn matches_slice(haystack: &[char], needle: &[char], pos: usize) -> bool {
    pos + needle.len() <= haystack.len() && &haystack[pos..pos + needle.len()] == needle
}

fn first_visible(iter: impl Iterator<Item = char>) -> Option<char> {
    let mut inside = false;
    for ch in iter {
        if ch == OPEN || ch == CLOSE {
            inside = !inside;
        } else if !inside {
            return Some(ch);
        }
    }
    None
}

enum InlineFrame {
    Mark(&'static str),
    Link(String),
    Image(String),
}

/// 将 GFM Markdown 转换为 Jira Server / Data Center Wiki Markup。
///
/// 支持：
/// - 标题 `h1.` ~ `h6.`
/// - 无序/有序嵌套列表 `*` / `#`（含任务列表 `☑` / `☐`）
/// - 代码块 `{code:lang}...{code}`（内部不经过行内修饰符转义）
/// - 引用块 `{quote}...{quote}`
/// - GFM 表格 `||表头||` / `|单元格|`
/// - 链接 `[文本|URL]`、图片 `!URL!`、分割线 `----`
/// - 中英文混排紧邻安全的加粗 `*`/`{*}`、斜体 `_`/`{_}`、删除线 `-`/`{-}`、行内代码 `{{`/`{{{}}}`
pub fn markdown_to_jira_markup(md: &str) -> String {
    if md.trim().is_empty() {
        return String::new();
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let events: Vec<Event<'_>> = Parser::new_ext(md, options).collect();
    render_events(&events).trim().to_string()
}

fn render_events(events: &[Event<'_>]) -> String {
    let mut out_stack: Vec<String> = vec![String::new()];
    let mut inline_buf = String::new();
    let mut inline_stack: Vec<(InlineFrame, String)> = Vec::new();

    let mut list_stack: Vec<char> = Vec::new();
    let mut item_prefix_emitted: Vec<bool> = Vec::new();

    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_buf = String::new();

    let mut in_table = false;
    let mut in_table_head = false;
    let mut in_table_cell = false;
    let mut table_cells: Vec<String> = Vec::new();

    let push_inline =
        |inline_buf: &mut String, inline_stack: &mut Vec<(InlineFrame, String)>, s: &str| {
            if let Some((_, top)) = inline_stack.last_mut() {
                top.push_str(s);
            } else {
                inline_buf.push_str(s);
            }
        };

    let flush_item_inline = |out: &mut String,
                             inline_buf: &mut String,
                             list_stack: &[char],
                             item_prefix_emitted: &mut [bool]| {
        let raw = std::mem::take(inline_buf);
        let resolved = resolve_inline_marks(&raw);
        let trimmed = resolved.trim();
        if trimmed.is_empty() {
            return;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        let emitted = item_prefix_emitted.last_mut();
        if let Some(flag) = emitted
            && !*flag
        {
            let prefix: String = list_stack.iter().collect();
            out.push_str(&prefix);
            out.push(' ');
            *flag = true;
        }
        out.push_str(trimmed);
        out.push('\n');
    };

    for event in events {
        if in_code_block {
            match event {
                Event::Text(t) => code_buf.push_str(t),
                Event::End(TagEnd::CodeBlock) => {
                    in_code_block = false;
                    let out = out_stack.last_mut().unwrap();
                    if list_stack.is_empty() {
                        ensure_block_sep(out);
                    } else if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    if code_lang.is_empty() {
                        out.push_str("{code}\n");
                    } else {
                        out.push_str(&format!("{{code:{code_lang}}}\n"));
                    }
                    let body = code_buf.trim_end_matches('\n');
                    if !body.is_empty() {
                        out.push_str(body);
                        out.push('\n');
                    }
                    out.push_str("{code}\n");
                    if list_stack.is_empty() {
                        out.push('\n');
                    }
                    code_buf.clear();
                    code_lang.clear();
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { .. } => {
                    inline_buf.clear();
                }
                Tag::Paragraph => {
                    if list_stack.is_empty() {
                        inline_buf.clear();
                    }
                }
                Tag::BlockQuote(_) => {
                    if !list_stack.is_empty() {
                        let out = out_stack.last_mut().unwrap();
                        flush_item_inline(
                            out,
                            &mut inline_buf,
                            &list_stack,
                            &mut item_prefix_emitted,
                        );
                    }
                    out_stack.push(String::new());
                }
                Tag::CodeBlock(kind) => {
                    if !list_stack.is_empty() {
                        let out = out_stack.last_mut().unwrap();
                        flush_item_inline(
                            out,
                            &mut inline_buf,
                            &list_stack,
                            &mut item_prefix_emitted,
                        );
                    }
                    in_code_block = true;
                    code_lang = match kind {
                        CodeBlockKind::Fenced(lang) => lang
                            .split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code_buf.clear();
                }
                Tag::List(start) => {
                    if !list_stack.is_empty() {
                        let out = out_stack.last_mut().unwrap();
                        flush_item_inline(
                            out,
                            &mut inline_buf,
                            &list_stack,
                            &mut item_prefix_emitted,
                        );
                    } else {
                        ensure_block_sep(out_stack.last_mut().unwrap());
                    }
                    list_stack.push(if start.is_some() { '#' } else { '*' });
                }
                Tag::Item => {
                    inline_buf.clear();
                    item_prefix_emitted.push(false);
                }
                Tag::Table(_) => {
                    ensure_block_sep(out_stack.last_mut().unwrap());
                    in_table = true;
                }
                Tag::TableHead => {
                    in_table_head = true;
                    table_cells.clear();
                }
                Tag::TableRow => {
                    table_cells.clear();
                }
                Tag::TableCell => {
                    in_table_cell = true;
                    inline_buf.clear();
                }
                Tag::Strong => inline_stack.push((InlineFrame::Mark("*"), String::new())),
                Tag::Emphasis => inline_stack.push((InlineFrame::Mark("_"), String::new())),
                Tag::Strikethrough => inline_stack.push((InlineFrame::Mark("-"), String::new())),
                Tag::Link { dest_url, .. } => {
                    inline_stack.push((InlineFrame::Link(dest_url.to_string()), String::new()));
                }
                Tag::Image { dest_url, .. } => {
                    inline_stack.push((InlineFrame::Image(dest_url.to_string()), String::new()));
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(level) => {
                    let out = out_stack.last_mut().unwrap();
                    ensure_block_sep(out);
                    let lvl = heading_num(*level);
                    let text = resolve_inline_marks(&std::mem::take(&mut inline_buf));
                    out.push_str(&format!("h{lvl}. {}\n\n", text.trim()));
                }
                TagEnd::Paragraph => {
                    let out = out_stack.last_mut().unwrap();
                    if !list_stack.is_empty() {
                        flush_item_inline(
                            out,
                            &mut inline_buf,
                            &list_stack,
                            &mut item_prefix_emitted,
                        );
                    } else {
                        let text = resolve_inline_marks(&std::mem::take(&mut inline_buf));
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            ensure_block_sep(out);
                            out.push_str(trimmed);
                            out.push_str("\n\n");
                        }
                    }
                }
                TagEnd::BlockQuote(_) => {
                    let inner = out_stack.pop().unwrap_or_default();
                    let out = out_stack.last_mut().unwrap();
                    let trimmed = inner.trim();
                    ensure_block_sep(out);
                    out.push_str("{quote}\n");
                    if !trimmed.is_empty() {
                        out.push_str(trimmed);
                        out.push('\n');
                    }
                    out.push_str("{quote}\n\n");
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                    if list_stack.is_empty() {
                        let out = out_stack.last_mut().unwrap();
                        if !out.ends_with("\n\n") {
                            if !out.ends_with('\n') {
                                out.push('\n');
                            }
                            out.push('\n');
                        }
                    }
                }
                TagEnd::Item => {
                    let out = out_stack.last_mut().unwrap();
                    flush_item_inline(out, &mut inline_buf, &list_stack, &mut item_prefix_emitted);
                    item_prefix_emitted.pop();
                }
                TagEnd::TableCell => {
                    in_table_cell = false;
                    let resolved = resolve_inline_marks(&std::mem::take(&mut inline_buf));
                    let cell = resolved.trim();
                    table_cells.push(if cell.is_empty() {
                        " ".into()
                    } else {
                        cell.to_string()
                    });
                }
                TagEnd::TableHead => {
                    let out = out_stack.last_mut().unwrap();
                    if !table_cells.is_empty() {
                        out.push_str("||");
                        out.push_str(&table_cells.join("||"));
                        out.push_str("||\n");
                        table_cells.clear();
                    }
                    in_table_head = false;
                }
                TagEnd::TableRow => {
                    let out = out_stack.last_mut().unwrap();
                    if !table_cells.is_empty() {
                        let sep = if in_table_head { "||" } else { "|" };
                        out.push_str(sep);
                        out.push_str(&table_cells.join(sep));
                        out.push_str(sep);
                        out.push('\n');
                        table_cells.clear();
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    let out = out_stack.last_mut().unwrap();
                    out.push('\n');
                }
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                    if let Some((InlineFrame::Mark(mark), inner)) = inline_stack.pop() {
                        let wrapped = wrap_inline_mark(mark, &inner);
                        push_inline(&mut inline_buf, &mut inline_stack, &wrapped);
                    }
                }
                TagEnd::Link => {
                    if let Some((InlineFrame::Link(url), inner)) = inline_stack.pop() {
                        let label = resolve_inline_marks(&inner);
                        let label_trimmed = label.trim();
                        let url_trimmed = url.trim();
                        let rendered = if url_trimmed.is_empty() || url_trimmed.starts_with("ws://")
                        {
                            label_trimmed.to_string()
                        } else if label_trimmed.is_empty() {
                            format!("[{url_trimmed}]")
                        } else {
                            format!("[{label_trimmed}|{url_trimmed}]")
                        };
                        push_inline(&mut inline_buf, &mut inline_stack, &rendered);
                    }
                }
                TagEnd::Image => {
                    if let Some((InlineFrame::Image(url), _alt)) = inline_stack.pop() {
                        let url_trimmed = url.trim();
                        if !url_trimmed.is_empty() {
                            let rendered = format!("!{url_trimmed}!");
                            push_inline(&mut inline_buf, &mut inline_stack, &rendered);
                        }
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if in_table_cell || in_table {
                    let escaped = t.replace('|', "\\|");
                    push_inline(&mut inline_buf, &mut inline_stack, &escaped);
                } else {
                    push_inline(&mut inline_buf, &mut inline_stack, t);
                }
            }
            Event::Code(c) => {
                let escaped_braces = c.replace('{', "\\{").replace('}', "\\}");
                let code_text = if in_table_cell {
                    escaped_braces.replace('|', "\\|")
                } else {
                    escaped_braces
                };
                let wrapped = wrap_inline_mark("{{", &code_text);
                push_inline(&mut inline_buf, &mut inline_stack, &wrapped);
            }
            Event::SoftBreak | Event::HardBreak => {
                if in_table_cell {
                    push_inline(&mut inline_buf, &mut inline_stack, " ");
                } else {
                    push_inline(&mut inline_buf, &mut inline_stack, "\n");
                }
            }
            Event::Rule => {
                let out = out_stack.last_mut().unwrap();
                ensure_block_sep(out);
                out.push_str("----\n\n");
            }
            Event::TaskListMarker(checked) => {
                push_inline(
                    &mut inline_buf,
                    &mut inline_stack,
                    if *checked { "☑ " } else { "☐ " },
                );
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                push_inline(&mut inline_buf, &mut inline_stack, raw);
            }
            _ => {}
        }
    }

    if !inline_buf.trim().is_empty() {
        let out = out_stack.last_mut().unwrap();
        let resolved = resolve_inline_marks(&inline_buf);
        out.push_str(resolved.trim());
    }

    out_stack.pop().unwrap_or_default()
}

fn heading_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn ensure_block_sep(out: &mut String) {
    if out.is_empty() {
        return;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if out.ends_with("\n\n") {
        return;
    }
    if out.ends_with('\n') {
        out.push('\n');
    } else {
        out.push_str("\n\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_cjk_adjacent_marks_to_braces() {
        let cjk = format!("前{}后", wrap_inline_mark("*", "粗体"));
        assert_eq!(resolve_inline_marks(&cjk), "前{*}粗体{*}后");

        let spaced = format!("before {} after", wrap_inline_mark("*", "bold"));
        assert_eq!(resolve_inline_marks(&spaced), "before *bold* after");

        let code = format!("中文{}结尾", wrap_inline_mark("{{", "foo"));
        assert_eq!(resolve_inline_marks(&code), "中文{{{}foo{}}}结尾");
    }

    #[test]
    fn converts_mixed_cjk_inline_marks_and_links() {
        let md = "请在**发布前**检查`rate_limit`参数，删除~~旧配置~~并标注*重点*；English **bold** and `code` ok，详见[接口文档](https://wiki.example.com/p)与![架构图](https://cdn.example.com/a.png)";
        let jira = markdown_to_jira_markup(md);
        assert!(
            jira.contains("请在{*}发布前{*}检查{{{}rate_limit{}}}参数"),
            "{jira}"
        );
        assert!(jira.contains("删除{-}旧配置{-}并标注{_}重点{_}"), "{jira}");
        assert!(jira.contains("English *bold* and {{code}} ok"), "{jira}");
        assert!(
            jira.contains("[接口文档|https://wiki.example.com/p]"),
            "{jira}"
        );
        assert!(jira.contains("!https://cdn.example.com/a.png!"), "{jira}");
    }

    #[test]
    fn converts_headings_nested_lists_quotes_rules_tables_and_code_blocks() {
        let md = "\
# 一级标题

### 三级标题

- 外层无序一
  - 内层无序
    1. 三层有序
- [x] 已完成子项

> 第一段引用
>
> 第二段**强调**

---

| 模块 | 状态 | 链接 |
| --- | --- | --- |
| 鉴权 | **通过** | [PR](https://git.example.com/mr/1) |
| 限流 | `ok` |  |

```rust
fn check(a: &str) -> bool {
    // 代码块内 *不转义* 且保留原样
    !a.is_empty()
}
```
";
        let jira = markdown_to_jira_markup(md);
        assert!(jira.contains("h1. 一级标题\n\nh3. 三级标题"), "{jira}");
        assert!(
            jira.contains("* 外层无序一\n** 内层无序\n**# 三层有序\n* ☑ 已完成子项"),
            "{jira}"
        );
        assert!(
            jira.contains("{quote}\n第一段引用\n\n第二段{*}强调{*}\n{quote}"),
            "{jira}"
        );
        assert!(jira.contains("\n----\n"), "{jira}");
        assert!(jira.contains("||模块||状态||链接||"), "{jira}");
        assert!(
            jira.contains("|鉴权|*通过*|[PR|https://git.example.com/mr/1]|"),
            "{jira}"
        );
        assert!(jira.contains("|限流|{{ok}}| |"), "{jira}");
        assert!(
            jira.contains("{code:rust}\nfn check(a: &str) -> bool {\n    // 代码块内 *不转义* 且保留原样\n    !a.is_empty()\n}\n{code}"),
            "{jira}"
        );
    }

    #[test]
    fn upgrades_cjk_punctuation_adjacent_marks_and_escapes_inline_code_braces() {
        let md = "1. **完整报错信息**（文档里被截断）：\n2. （`origin/main`）与 `{asset_category}`";
        let jira = markdown_to_jira_markup(md);
        assert!(
            jira.contains("# {*}完整报错信息{*}（文档里被截断）："),
            "{jira}"
        );
        assert!(
            jira.contains("（{{{}origin/main{}}}）与 {{\\{asset_category\\}}}"),
            "{jira}"
        );
        // 跨行加粗按行分别包裹，避免 Jira 跨行修饰符失效
        assert_eq!(
            resolve_inline_marks(&wrap_inline_mark("*", "第一行\n第二行")),
            "*第一行*\n*第二行*"
        );
    }
}
