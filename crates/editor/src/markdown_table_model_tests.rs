use super::*;

const BASIC: &str = "| a | b |\n| --- | --- |\n| 1 | 2 |\n";

fn apply_edits(source: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0.start));
    let mut result = source.to_string();
    let mut previous_start = result.len();
    for (range, text) in edits {
        assert!(
            range.start <= range.end && range.end <= previous_start,
            "edit 重叠"
        );
        assert!(result.get(range.clone()).is_some(), "edit 不在字符边界");
        result.replace_range(range.clone(), &text);
        previous_start = range.start;
    }
    result
}

fn single_table(source: &str) -> MarkdownTable {
    let mut tables = parse_tables(source);
    assert_eq!(tables.len(), 1, "应恰好解析出一个表格");
    tables.pop().unwrap()
}

fn cell_texts<'a>(source: &'a str, row: &TableRow) -> Vec<&'a str> {
    row.cells.iter().map(|cell| &source[cell.clone()]).collect()
}

#[test]
fn parses_basic_table_with_trimmed_cells() {
    let table = single_table(BASIC);
    assert_eq!(table.column_count, 2);
    assert_eq!(table.rows.len(), 2);
    assert_eq!(table.range, 0..BASIC.trim_end().len());
    assert_eq!(&BASIC[table.rows[0].range.clone()], "| a | b |");
    assert_eq!(&BASIC[table.delimiter.range.clone()], "| --- | --- |");
    assert_eq!(cell_texts(BASIC, &table.rows[0]), vec!["a", "b"]);
    assert_eq!(cell_texts(BASIC, &table.rows[1]), vec!["1", "2"]);
    assert_eq!(table.rows[0].cells[0], 2..3);
}

#[test]
fn parses_table_without_outer_pipes() {
    let source = "a | b\n--- | ---\n1 | 2\n";
    let table = single_table(source);
    assert_eq!(table.column_count, 2);
    assert_eq!(cell_texts(source, &table.rows[0]), vec!["a", "b"]);
    assert_eq!(table.rows[0].cells[0], 0..1);
    assert_eq!(cell_texts(source, &table.rows[1]), vec!["1", "2"]);
}

#[test]
fn parses_empty_and_whitespace_cells() {
    let source = "| a |  |\n| --- | --- |\n|  | b |\n";
    let table = single_table(source);
    let header = &table.rows[0];
    assert!(header.cells[1].is_empty());
    assert_eq!(&source[header.cells[1].clone()], "");
    assert_eq!(cell_texts(source, &table.rows[1]), vec!["", "b"]);
}

#[test]
fn parses_escaped_pipe_inside_cell() {
    let source = "| a\\|b | c |\n| --- | --- |\n";
    let table = single_table(source);
    assert_eq!(table.column_count, 2);
    assert_eq!(cell_texts(source, &table.rows[0]), vec!["a\\|b", "c"]);
}

#[test]
fn parses_escaped_pipe_inside_inline_code() {
    let source = "| b `\\|` az | c |\n| --- | --- |\n";
    let table = single_table(source);
    assert_eq!(table.column_count, 2);
    assert_eq!(cell_texts(source, &table.rows[0]), vec!["b `\\|` az", "c"]);
}

#[test]
fn unescaped_pipe_inside_inline_code_follows_parser() {
    let source = "| `x|y` | c |\n| --- | --- | --- |\n";
    let table = single_table(source);
    assert_eq!(table.column_count, 3);
    assert_eq!(cell_texts(source, &table.rows[0]), vec!["`x", "y`", "c"]);
}

#[test]
fn parses_header_only_table() {
    let source = "| a | b |\n| --- | --- |\n";
    let table = single_table(source);
    assert_eq!(table.rows.len(), 1);
    assert_eq!(table.column_count, 2);
    assert_eq!(table.range, 0..source.trim_end().len());
    assert_eq!(&source[table.range], "| a | b |\n| --- | --- |");
}

#[test]
fn parses_multiple_tables() {
    let source = "intro\n\n| a |\n| --- |\n| 1 |\n\nmiddle\n\n| b | c |\n| --- | --- |\n\noutro\n";
    let tables = parse_tables(source);
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0].column_count, 1);
    assert_eq!(tables[1].column_count, 2);
    assert_eq!(&source[tables[0].range.clone()], "| a |\n| --- |\n| 1 |");
    assert_eq!(&source[tables[1].range.clone()], "| b | c |\n| --- | --- |");
}

#[test]
fn ignores_non_table_text() {
    assert!(parse_tables("just text\n").is_empty());
    assert!(parse_tables("| a | b |\nno delimiter\n").is_empty());
    assert!(parse_tables("").is_empty());
}

#[test]
fn rejects_mismatched_delimiter() {
    assert!(parse_tables("| a | b |\n| --- |\n| 1 | 2 |\n").is_empty());
}

#[test]
fn leaves_table_lines_with_container_markers_as_source() {
    assert!(parse_tables("> | a | b |\n> | --- | --- |\n").is_empty());
    assert!(parse_tables("- | a | b |\n  | --- | --- |\n").is_empty());
}

#[test]
fn nested_list_table_preserves_indent_during_row_edits() {
    let source = "- item\n\n  | a | b |\n  | --- | --- |\n  | 1 | 2 |";
    let table = single_table(source);
    assert_eq!(cell_texts(source, &table.rows[0]), ["a", "b"]);
    let edits = table
        .edit(source, TableAction::InsertRow { index: 2 })
        .unwrap();
    let with_row = apply_edits(source, edits);
    assert_eq!(with_row, format!("{source}\n  |  |  |"));
    let edits = single_table(&with_row)
        .edit(&with_row, TableAction::DeleteRow { index: 2 })
        .unwrap();
    assert_eq!(apply_edits(&with_row, edits), source);
}

#[test]
fn parses_crlf_line_endings() {
    let source = "| a | b |\r\n| --- | --- |\r\n| 1 | 2 |\r\n";
    let table = single_table(source);
    assert_eq!(&source[table.rows[0].range.clone()], "| a | b |");
    assert_eq!(&source[table.rows[1].range.clone()], "| 1 | 2 |");
    assert_eq!(cell_texts(source, &table.rows[1]), vec!["1", "2"]);
    let edits = table
        .edit(source, TableAction::InsertRow { index: 2 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(
        result,
        "| a | b |\r\n| --- | --- |\r\n| 1 | 2 |\r\n|  |  |\r\n"
    );
}

#[test]
fn parses_unicode_cell_content() {
    let source = "| 名称 | 值 |\n| --- | --- |\n| 苹果 | 3 |\n";
    let table = single_table(source);
    assert_eq!(cell_texts(source, &table.rows[0]), vec!["名称", "值"]);
    assert_eq!(table.rows[0].cells[0], 2..8);
    let edits = table
        .edit(source, TableAction::InsertColumn { index: 1 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(
        result,
        "| 名称 |  | 值 |\n| --- | --- | --- |\n| 苹果 |  | 3 |\n"
    );
    assert_eq!(single_table(&result).column_count, 3);
}

#[test]
fn pads_short_body_rows() {
    let source = "| a | b |\n| --- | --- |\n| 1 |\n";
    let table = single_table(source);
    let body = &table.rows[1];
    assert_eq!(body.cells.len(), 2);
    assert_eq!(cell_texts(source, body), vec!["1", ""]);
    assert!(body.cells[1].is_empty());
    assert_eq!(body.cells[1].start, body.range.end);
}

#[test]
fn excess_cells_stay_out_of_model() {
    let source = "| a | b |\n| --- | --- |\n| 1 | 2 | 3 |\n";
    let table = single_table(source);
    assert_eq!(table.rows[1].cells.len(), 2);
    assert_eq!(cell_texts(source, &table.rows[1]), vec!["1", "2"]);
}

#[test]
fn insert_row_after_header() {
    let table = single_table(BASIC);
    let edits = table
        .edit(BASIC, TableAction::InsertRow { index: 1 })
        .unwrap();
    assert_eq!(
        apply_edits(BASIC, edits),
        "| a | b |\n| --- | --- |\n|  |  |\n| 1 | 2 |\n"
    );
}

#[test]
fn insert_row_middle_and_end() {
    let source = "| a |\n| --- |\n| 1 |\n| 2 |\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::InsertRow { index: 2 })
        .unwrap();
    assert_eq!(
        apply_edits(source, edits),
        "| a |\n| --- |\n| 1 |\n|  |\n| 2 |\n"
    );
    let edits = table
        .edit(source, TableAction::InsertRow { index: 3 })
        .unwrap();
    assert_eq!(
        apply_edits(source, edits),
        "| a |\n| --- |\n| 1 |\n| 2 |\n|  |\n"
    );
}

#[test]
fn insert_row_at_end_without_trailing_newline() {
    let source = "| a |\n| --- |\n| 1 |";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::InsertRow { index: 2 })
        .unwrap();
    assert_eq!(apply_edits(source, edits), "| a |\n| --- |\n| 1 |\n|  |");
}

#[test]
fn insert_row_header_only_table() {
    let source = "| a | b |\n| --- | --- |";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::InsertRow { index: 1 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "| a | b |\n| --- | --- |\n|  |  |");
    assert_eq!(single_table(&result).rows.len(), 2);
}

#[test]
fn insert_row_rejects_invalid_index() {
    let table = single_table(BASIC);
    assert!(
        table
            .edit(BASIC, TableAction::InsertRow { index: 0 })
            .is_err()
    );
    assert!(
        table
            .edit(BASIC, TableAction::InsertRow { index: 3 })
            .is_err()
    );
}

#[test]
fn delete_row_body() {
    let table = single_table(BASIC);
    let edits = table
        .edit(BASIC, TableAction::DeleteRow { index: 1 })
        .unwrap();
    assert_eq!(apply_edits(BASIC, edits), "| a | b |\n| --- | --- |\n");
}

#[test]
fn delete_row_last_without_trailing_newline() {
    let source = "| a |\n| --- |\n| 1 |";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::DeleteRow { index: 1 })
        .unwrap();
    assert_eq!(apply_edits(source, edits), "| a |\n| --- |");

    let crlf_source = "| a |\r\n| --- |\r\n| 1 |";
    let crlf_table = single_table(crlf_source);
    let edits = crlf_table
        .edit(crlf_source, TableAction::DeleteRow { index: 1 })
        .unwrap();
    assert_eq!(apply_edits(crlf_source, edits), "| a |\r\n| --- |");
}

#[test]
fn delete_row_rejects_header_and_out_of_range() {
    let table = single_table(BASIC);
    assert!(
        table
            .edit(BASIC, TableAction::DeleteRow { index: 0 })
            .is_err()
    );
    assert!(
        table
            .edit(BASIC, TableAction::DeleteRow { index: 2 })
            .is_err()
    );
    let header_only = single_table("| a |\n| --- |\n");
    assert!(
        header_only
            .edit("| a |\n| --- |\n", TableAction::DeleteRow { index: 1 })
            .is_err()
    );
}

#[test]
fn insert_column_start_middle_end() {
    let table = single_table(BASIC);
    let edits = table
        .edit(BASIC, TableAction::InsertColumn { index: 0 })
        .unwrap();
    assert_eq!(
        apply_edits(BASIC, edits),
        "|  | a | b |\n| --- | --- | --- |\n|  | 1 | 2 |\n"
    );
    let edits = table
        .edit(BASIC, TableAction::InsertColumn { index: 1 })
        .unwrap();
    assert_eq!(
        apply_edits(BASIC, edits),
        "| a |  | b |\n| --- | --- | --- |\n| 1 |  | 2 |\n"
    );
    let edits = table
        .edit(BASIC, TableAction::InsertColumn { index: 2 })
        .unwrap();
    let result = apply_edits(BASIC, edits);
    assert_eq!(result, "| a | b |  |\n| --- | --- | --- |\n| 1 | 2 |  |\n");
    assert_eq!(single_table(&result).column_count, 3);
}

#[test]
fn insert_column_without_outer_pipes() {
    let source = "a | b\n--- | ---\n1 | 2\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::InsertColumn { index: 0 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "|  | a | b\n| --- | --- | ---\n|  | 1 | 2\n");
    let reparsed = single_table(&result);
    assert_eq!(reparsed.column_count, 3);
    assert_eq!(cell_texts(&result, &reparsed.rows[0]), vec!["", "a", "b"]);
    assert_eq!(cell_texts(&result, &reparsed.rows[1]), vec!["", "1", "2"]);
    let edits = table
        .edit(source, TableAction::InsertColumn { index: 2 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "a | b |  |\n--- | --- | ---\n1 | 2 |  |\n");
    let reparsed = single_table(&result);
    assert_eq!(reparsed.column_count, 3);
    assert_eq!(cell_texts(&result, &reparsed.rows[0]), vec!["a", "b", ""]);
    assert_eq!(cell_texts(&result, &reparsed.rows[1]), vec!["1", "2", ""]);
}

#[test]
fn insert_column_single_column_table_with_trailing_pipe_only() {
    let source = "a |\n--- |\n1 |\n";
    let table = single_table(source);
    assert_eq!(table.column_count, 1);
    let edits = table
        .edit(source, TableAction::InsertColumn { index: 0 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "|  | a |\n| --- | --- |\n|  | 1 |\n");
    let reparsed = single_table(&result);
    assert_eq!(reparsed.column_count, 2);
    assert_eq!(cell_texts(&result, &reparsed.rows[0]), vec!["", "a"]);
    let edits = table
        .edit(source, TableAction::InsertColumn { index: 1 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "a |  |\n--- | --- |\n1 |  |\n");
    let reparsed = single_table(&result);
    assert_eq!(reparsed.column_count, 2);
    assert_eq!(cell_texts(&result, &reparsed.rows[1]), vec!["1", ""]);
}

#[test]
fn insert_column_header_only_table() {
    let source = "| a | b |\n| --- | --- |\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::InsertColumn { index: 1 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "| a |  | b |\n| --- | --- | --- |\n");
    assert_eq!(single_table(&result).column_count, 3);
}

#[test]
fn insert_column_short_row_implicit_region_unchanged() {
    let source = "| a | b |\n| --- | --- |\n| 1 |\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::InsertColumn { index: 2 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "| a | b |  |\n| --- | --- | --- |\n| 1 |\n");
    let reparsed = single_table(&result);
    assert_eq!(reparsed.column_count, 3);
    assert_eq!(cell_texts(&result, &reparsed.rows[1]), vec!["1", "", ""]);
}

#[test]
fn insert_column_rejects_out_of_range() {
    let table = single_table(BASIC);
    assert!(
        table
            .edit(BASIC, TableAction::InsertColumn { index: 3 })
            .is_err()
    );
}

#[test]
fn delete_column_first_middle_last() {
    let source = "| a | b | c |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 0 })
        .unwrap();
    assert_eq!(
        apply_edits(source, edits),
        "| b | c |\n| --- | --- |\n| 2 | 3 |\n"
    );
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 1 })
        .unwrap();
    assert_eq!(
        apply_edits(source, edits),
        "| a | c |\n| --- | --- |\n| 1 | 3 |\n"
    );
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 2 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "| a | b |\n| --- | --- |\n| 1 | 2 |\n");
    assert_eq!(single_table(&result).column_count, 2);
}

#[test]
fn delete_column_without_outer_pipes() {
    let source = "a | b\n--- | ---\n1 | 2\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 0 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, " b |\n --- |\n 2 |\n");
    let reparsed = single_table(&result);
    assert_eq!(reparsed.column_count, 1);
    assert_eq!(cell_texts(&result, &reparsed.rows[0]), vec!["b"]);
    assert_eq!(cell_texts(&result, &reparsed.rows[1]), vec!["2"]);
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 1 })
        .unwrap();
    let result = apply_edits(source, edits);
    // 删列保留原单元格尾随空格，再补尾竖线，因此出现双空格。
    assert_eq!(result, "a  |\n---  |\n1  |\n");
    let reparsed = single_table(&result);
    assert_eq!(reparsed.column_count, 1);
    assert_eq!(cell_texts(&result, &reparsed.rows[0]), vec!["a"]);
    assert_eq!(cell_texts(&result, &reparsed.rows[1]), vec!["1"]);
}

#[test]
fn delete_column_first_with_trailing_pipe_only() {
    let source = "a | b |\n--- | --- |\n1 | 2 |\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 0 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, " b |\n --- |\n 2 |\n");
    let reparsed = single_table(&result);
    assert_eq!(reparsed.column_count, 1);
    assert_eq!(cell_texts(&result, &reparsed.rows[1]), vec!["2"]);
}

#[test]
fn delete_column_rejects_last_column_and_out_of_range() {
    let source = "| a |\n| --- |\n| 1 |\n";
    let table = single_table(source);
    assert!(
        table
            .edit(source, TableAction::DeleteColumn { index: 0 })
            .is_err()
    );
    let table = single_table(BASIC);
    assert!(
        table
            .edit(BASIC, TableAction::DeleteColumn { index: 2 })
            .is_err()
    );
}

#[test]
fn delete_column_preserves_excess_cells() {
    let source = "| a | b |\n| --- | --- |\n| 1 | 2 | 3 |\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 1 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "| a |\n| --- |\n| 1 | 3 |\n");
    assert!(result.contains("3"));
}

#[test]
fn insert_column_preserves_excess_cells() {
    let source = "| a | b |\n| --- | --- |\n| 1 | 2 | 3 |\n";
    let table = single_table(source);
    let edits = table
        .edit(source, TableAction::InsertColumn { index: 2 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(
        result,
        "| a | b |  |\n| --- | --- | --- |\n| 1 | 2 |  | 3 |\n"
    );
}

#[test]
fn delete_column_short_row() {
    let source = "| a | b |\n| --- | --- |\n| 1 |\n";
    let table = single_table(source);
    // 索引落在隐式补齐区域：body 行无需改动。
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 1 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "| a |\n| --- |\n| 1 |\n");
    assert_eq!(single_table(&result).column_count, 1);
    // 删掉唯一显式单元格时整行改写为规范空行，避免留下终止表格的空行。
    let edits = table
        .edit(source, TableAction::DeleteColumn { index: 0 })
        .unwrap();
    let result = apply_edits(source, edits);
    assert_eq!(result, "| b |\n| --- |\n|  |\n");
    assert_eq!(single_table(&result).rows.len(), 2);
}

#[test]
fn column_insert_delete_roundtrip() {
    let table = single_table(BASIC);
    let edits = table
        .edit(BASIC, TableAction::InsertColumn { index: 1 })
        .unwrap();
    let inserted = apply_edits(BASIC, edits);
    let reparsed = single_table(&inserted);
    let edits = reparsed
        .edit(&inserted, TableAction::DeleteColumn { index: 1 })
        .unwrap();
    assert_eq!(apply_edits(&inserted, edits), BASIC);
}

#[test]
fn row_insert_delete_roundtrip() {
    let table = single_table(BASIC);
    let edits = table
        .edit(BASIC, TableAction::InsertRow { index: 1 })
        .unwrap();
    let inserted = apply_edits(BASIC, edits);
    let reparsed = single_table(&inserted);
    let edits = reparsed
        .edit(&inserted, TableAction::DeleteRow { index: 1 })
        .unwrap();
    assert_eq!(apply_edits(&inserted, edits), BASIC);
}

#[test]
fn edits_leave_surrounding_text_unchanged() {
    let source = format!("before\n\n{BASIC}\nafter\n");
    let table = single_table(&source);
    let edits = table
        .edit(&source, TableAction::InsertRow { index: 1 })
        .unwrap();
    let result = apply_edits(&source, edits);
    assert!(result.starts_with("before\n\n"));
    assert!(result.ends_with("\nafter\n"));
    assert_eq!(parse_tables(&result).len(), 1);
}

#[test]
fn edit_rejects_stale_source() {
    let table = single_table(BASIC);
    let shifted = format!("x\n{BASIC}");
    assert!(
        table
            .edit(&shifted, TableAction::InsertRow { index: 1 })
            .is_err()
    );
    let mutated = BASIC.replace("| a |", "| a x");
    assert!(
        table
            .edit(&mutated, TableAction::DeleteColumn { index: 0 })
            .is_err()
    );
    assert!(table.edit("", TableAction::InsertRow { index: 1 }).is_err());
}

#[test]
fn parses_header_only_table_without_trailing_newline() {
    let source = "| a | b |\n| --- | --- |";
    let table = single_table(source);
    assert_eq!(table.rows.len(), 1);
    assert_eq!(table.range, 0..source.len());
    assert_eq!(&source[table.delimiter.range], "| --- | --- |");
}
