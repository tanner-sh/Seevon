//! Jira Wiki 标记中文安全行内修饰符转义（移植自 Swift 版 `NWZRich/JiraMarkup.swift`）。
//!
//! Jira Server/DC 解析 `*粗体*` 等行内标记时要求两侧不能紧邻字母、数字或汉字；
//! 当修饰符紧邻中文/字母/数字时，必须升级为 `{*}粗体{*}` 花括号形式才能正确渲染。

const OPEN: char = '\u{e000}';
const CLOSE: char = '\u{e001}';

/// 用内部哨兵包裹待解析的 Jira 行内修饰符（如 `*`、`_`、`+`、`-`、`^`、`~`、`{{`）。
pub fn wrap_inline_mark(mark: &str, text: &str) -> String {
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
        let needs_braces = before.is_some_and(char::is_alphanumeric) || after.is_some_and(char::is_alphanumeric);
        let right = if mark == "{{" { "}}" } else { mark.as_str() };
        let open_rep: Vec<char> = if needs_braces { format!("{{{mark}}}") } else { mark.clone() }.chars().collect();
        let close_rep: Vec<char> = if needs_braces { format!("{{{right}}}") } else { right.to_string() }.chars().collect();

        chars.splice(close_pos..close_pos + close_token.len(), close_rep);
        chars.splice(start..=end, open_rep);
    }

    chars.into_iter().filter(|&c| c != OPEN && c != CLOSE).collect()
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
}
