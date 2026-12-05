use gpui::SharedString;

pub(crate) fn language_display_name(name: &SharedString) -> SharedString {
    let translated = match name.as_ref() {
        "Chinese" | "Chinese (Simplified)" => "简体中文",
        "Chinese (Traditional)" => "繁体中文",
        "English" => "英语",
        "Japanese" => "日语",
        "Korean" => "韩语",
        "French" => "法语",
        "German" => "德语",
        "Spanish" => "西班牙语",
        "Portuguese" => "葡萄牙语",
        "Italian" => "意大利语",
        "Dutch" => "荷兰语",
        "Polish" => "波兰语",
        "Russian" => "俄语",
        "Turkish" => "土耳其语",
        "Swedish" => "瑞典语",
        "Norwegian" => "挪威语",
        "Danish" => "丹麦语",
        "Finnish" => "芬兰语",
        "Czech" => "捷克语",
        "Greek" => "希腊语",
        "Hebrew" => "希伯来语",
        "Arabic" => "阿拉伯语",
        "Hindi" => "印地语",
        "Indonesian" => "印度尼西亚语",
        "Thai" => "泰语",
        "Vietnamese" => "越南语",
        _ => return name.clone(),
    };
    translated.into()
}

pub(crate) fn enum_display_name(name: &str) -> &str {
    match name {
        "None" => "无",
        "Off" => "关闭",
        "On" => "开启",
        "Always" => "始终",
        "Never" => "从不",
        "Auto" => "自动",
        "Automatic" => "自动",
        "System" | "SystemDefault" | "PlatformDefault" => "跟随系统",
        "Default" => "默认",
        "All" => "全部",
        "Information" | "Info" => "信息",
        "Warning" => "警告",
        "Error" => "错误",
        "Hint" => "提示",
        "Full" => "完整",
        "LeftOpen" => "左侧开放",
        "RightOpen" => "右侧开放",
        "LeftOnly" => "仅左侧",
        "Hover" => "悬停时",
        "OnePage" => "一页",
        "VerticalScrollMargin" => "垂直滚动边距",
        "Bar" => "竖线",
        "Block" => "块",
        "Underline" => "下划线",
        "Hollow" => "空心",
        "Select" => "选择",
        "Open" => "打开",
        "Client" => "客户端",
        "Server" => "服务端",
        "CloseWindow" => "关闭窗口",
        "KeepWindowOpen" => "保持窗口打开",
        "OnTyping" => "输入时",
        "OnTypingAndAction" => "输入或执行操作时",
        "EditorWidth" => "编辑器宽度",
        "Bounded" => "指定宽度",
        "PreferLine" => "优先单行",
        "Same" => "与原行相同",
        "ExtraOne" => "增加一级",
        "ExtraTwo" => "增加两级",
        "SyntaxAware" => "根据语法",
        "PreserveIndent" => "保留缩进",
        "Alt" => "Alt",
        "CmdOrCtrl" => "Command / Control",
        "VSCode" => "VS Code",
        "JetBrains" => "JetBrains",
        "SublimeText" => "Sublime Text",
        "TextMate" => "TextMate",
        "Emacs" => "Emacs",
        "Cursor" => "Cursor",
        "Atom" => "Atom",
        "Zed" => "BottleBook",
        "OnFocusChange" => "焦点变化时",
        "OnBlur" => "失去焦点时",
        "OnSubmit" => "提交时",
        "Manual" => "手动",
        "Immediate" => "即时",
        "Debounced" => "延迟执行",
        "Minimal" => "精简",
        "Compact" => "紧凑",
        "Comfortable" => "舒适",
        "Standard" => "标准",
        "Small" => "小",
        "Medium" => "中",
        "Large" => "大",
        "Horizontal" => "水平",
        "Vertical" => "垂直",
        "Top" => "顶部",
        "Bottom" => "底部",
        "Left" => "左侧",
        "Right" => "右侧",
        "Center" => "居中",
        "Read" => "读取",
        "Write" => "写入",
        "Edit" => "编辑",
        "Execute" => "执行",
        "Allow" => "允许",
        "Deny" => "拒绝",
        "Ask" => "询问",
        "Once" => "仅本次",
        "Session" => "会话期间",
        "Global" => "全局",
        "Project" => "项目",
        "User" => "用户",
        _ => name,
    }
}

pub(crate) fn normalize_search_text(input: &str) -> String {
    input
        .chars()
        .map(|character| {
            if ('\u{ff01}'..='\u{ff5e}').contains(&character) {
                (character as u32 - 0xfee0) as u8 as char
            } else if matches!(
                character,
                '，' | '。' | '；' | '：' | '、' | '（' | '）' | '【' | '】' | '「' | '」'
            ) {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .to_lowercase()
}

pub(crate) fn search_words(input: &str) -> Vec<String> {
    let normalized = normalize_search_text(input);
    let mut words = Vec::new();
    let mut current = String::new();
    let mut current_is_cjk = false;

    for character in normalized.chars() {
        let is_cjk = ('\u{3400}'..='\u{9fff}').contains(&character);
        let is_word = character.is_alphanumeric();
        if is_word && (!current.is_empty() && is_cjk != current_is_cjk) {
            words.push(std::mem::take(&mut current));
        }
        if is_word {
            current_is_cjk = is_cjk;
            current.push(character);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }

    let original_word_count = words.len();
    for index in 0..original_word_count {
        let word = &words[index];
        if word
            .chars()
            .any(|character| ('\u{3400}'..='\u{9fff}').contains(&character))
        {
            let characters: Vec<char> = word.chars().collect();
            for pair in characters.windows(2) {
                words.push(pair.iter().collect());
            }
        }
    }
    words
}

pub(crate) fn search_matches(text: &str, query: &str) -> bool {
    let normalized_text = normalize_search_text(text);
    let normalized_query = normalize_search_text(query);
    let words = search_words(&normalized_text);
    let compact_text: String = normalized_text
        .chars()
        .filter(|character| character.is_alphanumeric())
        .collect();
    normalized_query.split_whitespace().all(|query_word| {
        normalized_text.contains(query_word)
            || words.iter().any(|word| word.starts_with(query_word))
            || (!query_word.chars().any(char::is_whitespace)
                && compact_text.contains(
                    &query_word
                        .chars()
                        .filter(|character| character.is_alphanumeric())
                        .collect::<String>(),
                ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_search_supports_substrings_and_full_width_text() {
        assert!(search_matches("自动保存", "保存"));
        assert!(search_matches("自动保存", "自动 保存"));
        assert!(search_matches(" ＭＣＰ 服务器 ", "mcp"));
        assert!(!search_matches("自动保存", "手动保存"));
    }

    #[test]
    fn enum_translation_preserves_config_values() {
        assert_eq!(enum_display_name("OnFocusChange"), "焦点变化时");
        assert_eq!(enum_display_name("System"), "跟随系统");
        assert_eq!(enum_display_name("OpenAI"), "OpenAI");
    }
}
