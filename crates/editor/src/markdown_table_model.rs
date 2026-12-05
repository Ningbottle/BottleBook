//! Markdown 表格的源码范围模型与局部文本 edit 生成。
//!
//! 表格事实来源是 Markdown 文本本身：本模块只基于 `markdown::parser` 的事件
//! 提取独占各行的顶层和列表内表格，并为增删行列生成可交给 `Editor::transact` 的局部 edit。
//! 超额单元格保留原文，引用里的表格保留源码显示。

use std::ops::Range;

use anyhow::{Result, bail};
use markdown::parser::{MarkdownEvent, MarkdownTag, MarkdownTagEnd};

/// 表格源码快照。范围按字节计，行范围从表格标记起算，止于换行前。
#[derive(Clone, Debug)]
pub(super) struct MarkdownTable {
    pub range: Range<usize>,
    /// `rows[0]` 是 header；不含 delimiter 行。
    pub rows: Vec<TableRow>,
    pub column_count: usize,
    delimiter: TableRow,
    line_ending: &'static str,
}

#[derive(Clone, Debug)]
pub(super) struct TableRow {
    pub range: Range<usize>,
    /// `column_count` 个 trimmed 内容范围；源码未写出的补齐单元格是行尾空范围。
    pub cells: Vec<Range<usize>>,
    explicit_cell_count: usize,
    has_leading_pipe: bool,
    /// 显式单元格相关的分隔竖线偏移，含可选首尾竖线，不含超额单元格的竖线。
    pipes: Vec<usize>,
}

pub(super) struct EditableCell {
    pub range: Range<usize>,
    pub leading_delimiters: String,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum TableAction {
    InsertRow { index: usize },
    DeleteRow { index: usize },
    InsertColumn { index: usize },
    DeleteColumn { index: usize },
    DeleteTable,
}

#[cfg(test)]
pub(super) fn parse_tables(source: &str) -> Vec<MarkdownTable> {
    let events = markdown::parser::parse_markdown_events(source);
    parse_tables_from_events(source, &events)
}

pub(super) fn parse_tables_from_events(
    source: &str,
    events: &[(Range<usize>, MarkdownEvent)],
) -> Vec<MarkdownTable> {
    let mut tables = Vec::new();
    let mut depth = 0usize;
    let mut list_depth = 0usize;
    let mut metadata_depth = 0usize;
    let mut builder: Option<TableBuilder> = None;
    for (range, event) in events {
        match event {
            MarkdownEvent::Start(MarkdownTag::MetadataBlock(_)) => {
                metadata_depth += 1;
            }
            MarkdownEvent::End(MarkdownTagEnd::MetadataBlock(_)) => {
                metadata_depth = metadata_depth.saturating_sub(1);
            }
            _ if metadata_depth > 0 => {}
            MarkdownEvent::Start(tag) => {
                if depth == list_depth
                    && let MarkdownTag::Table(alignments) = &tag
                {
                    builder = Some(TableBuilder::new(alignments.len()));
                }
                if let Some(active) = &mut builder {
                    active.start(tag, range.clone());
                }
                depth += 1;
                if matches!(tag, MarkdownTag::List(_) | MarkdownTag::Item) {
                    list_depth += 1;
                }
            }
            MarkdownEvent::End(tag) => {
                depth = depth.saturating_sub(1);
                if matches!(tag, MarkdownTagEnd::List(_) | MarkdownTagEnd::Item) {
                    list_depth = list_depth.saturating_sub(1);
                }
                let Some(active) = builder.as_mut() else {
                    continue;
                };
                let is_table_end = matches!(tag, MarkdownTagEnd::Table);
                active.end(tag, range.clone());
                if is_table_end && let Some(table) = builder.take().and_then(|b| b.finish(source)) {
                    tables.push(table);
                }
            }
            _ => {}
        }
    }
    tables
}

impl MarkdownTable {
    /// 生成一次动作对应的局部 edit（范围基于传入的 `source`），不在此应用。
    /// 调用方需保证表格文本自 `parse_tables` 后未变化；范围与竖线字节会被校验。
    pub(super) fn edit(
        &self,
        source: &str,
        action: TableAction,
    ) -> Result<Vec<(Range<usize>, String)>> {
        self.validate(source)?;
        match action {
            TableAction::DeleteTable => {
                let start = line_start(source, self.range.start);
                let end = self.range.end + eol_len_after(source, self.range.end);
                Ok(vec![(start..end, String::new())])
            }
            TableAction::InsertRow { index } => self.insert_row(source, index),
            TableAction::DeleteRow { index } => self.delete_row(source, index),
            TableAction::InsertColumn { index } => {
                if index > self.column_count {
                    bail!("插入列索引 {index} 超出列数 {}", self.column_count);
                }
                let mut edits = Vec::new();
                for (row, cell_text) in self.lines_with_cell_text() {
                    if let Some(edit) = column_insert_edit(row, index, cell_text)? {
                        edits.push(edit);
                    }
                }
                Ok(edits)
            }
            TableAction::DeleteColumn { index } => {
                if self.column_count <= 1 {
                    bail!("不允许删除表格的最后一列");
                }
                if index >= self.column_count {
                    bail!("删除列索引 {index} 超出列数 {}", self.column_count);
                }
                let mut edits = Vec::new();
                for (row, _) in self.lines_with_cell_text() {
                    edits.extend(self.column_delete_edit(row, index)?);
                }
                Ok(edits)
            }
        }
    }

    /// header、delimiter、全部 body 行，按源码顺序；delimiter 的新单元格用 `---`。
    fn lines_with_cell_text(&self) -> impl Iterator<Item = (&TableRow, &'static str)> {
        std::iter::once((&self.rows[0], ""))
            .chain(std::iter::once((&self.delimiter, "---")))
            .chain(self.rows.iter().skip(1).map(|row| (row, "")))
    }

    fn insert_row(&self, source: &str, index: usize) -> Result<Vec<(Range<usize>, String)>> {
        if index == 0 || index > self.rows.len() {
            bail!("插入行索引 {index} 超出范围 1..={}", self.rows.len());
        }
        let anchor = if index == 1 {
            &self.delimiter
        } else {
            &self.rows[index - 1]
        };
        let indent = &source[line_start(source, anchor.range.start)..anchor.range.start];
        let row_text = format!("{indent}{}", empty_row_text(self.column_count));
        let eol_len = eol_len_after(source, anchor.range.end);
        let (at, text) = if eol_len == 0 {
            (anchor.range.end, format!("{}{row_text}", self.line_ending))
        } else {
            let eol = &source[anchor.range.end..anchor.range.end + eol_len];
            (anchor.range.end + eol_len, format!("{row_text}{eol}"))
        };
        Ok(vec![(at..at, text)])
    }

    fn delete_row(&self, source: &str, index: usize) -> Result<Vec<(Range<usize>, String)>> {
        if index == 0 || index >= self.rows.len() {
            bail!("删除行索引 {index} 非法：不能删除 header 或越界");
        }
        let row = &self.rows[index];
        let row_start = line_start(source, row.range.start);
        let eol_len = eol_len_after(source, row.range.end);
        let start = if eol_len > 0 {
            row_start
        } else {
            // 末行没有行尾换行时连同上一行的换行一起删除，避免留下空行。
            let prefix = &source[..row_start];
            if prefix.ends_with("\r\n") {
                row_start - 2
            } else if prefix.ends_with('\n') {
                row_start - 1
            } else {
                bail!("表格行前缺少行尾换行，源码与模型不一致");
            }
        };
        Ok(vec![(start..row.range.end + eol_len, String::new())])
    }

    fn column_delete_edit(
        &self,
        row: &TableRow,
        index: usize,
    ) -> Result<Vec<(Range<usize>, String)>> {
        if index >= row.explicit_cell_count {
            return Ok(Vec::new());
        }
        if row.explicit_cell_count == 1 {
            // 删掉唯一显式单元格会留下空行或孤立竖线，两者都会终止表格，
            // 因此整行改写为规范空行。
            let replacement = empty_row_text(self.column_count - 1);
            return Ok(vec![(row.range.clone(), replacement)]);
        }
        let range = match (row.pipe_before(index), row.pipe_after(index)) {
            (Some(before), Some(after)) => before..after,
            (None, Some(after)) => row.cells[index].start..after + 1,
            (Some(before), None) => before..row.range.end,
            (None, None) => bail!("表格行结构异常：单元格两侧都没有竖线"),
        };
        let mut edits = vec![(range, String::new())];
        if row.pipes.len() == 1 {
            // 删掉行内唯一竖线后该行不再能被解析为表格行，补一个尾竖线。
            let at = row.range.end;
            edits.push((at..at, " |".to_string()));
        }
        Ok(edits)
    }

    fn validate(&self, source: &str) -> Result<()> {
        if self.column_count == 0 || self.rows.is_empty() {
            bail!("表格模型为空");
        }
        if source.get(self.range.clone()).is_none() {
            bail!("表格范围超出源码或不在字符边界");
        }
        let bytes = source.as_bytes();
        for row in self.rows.iter().chain(std::iter::once(&self.delimiter)) {
            if source.get(row.range.clone()).is_none()
                || row.range.start < self.range.start
                || row.range.end > self.range.end
            {
                bail!("表格行范围超出源码或表格范围");
            }
            if source[line_start(source, row.range.start)..row.range.start]
                .bytes()
                .any(|byte| !matches!(byte, b' ' | b'\t'))
            {
                bail!("表格行前含有其他内容，源码与模型不一致");
            }
            if row.cells.len() != self.column_count {
                bail!("表格行列数与模型不一致");
            }
            for cell in &row.cells {
                if cell.start > cell.end || cell.start < row.range.start || cell.end > row.range.end
                {
                    bail!("表格单元格范围越界");
                }
            }
            for &pipe in &row.pipes {
                if pipe < row.range.start || pipe >= row.range.end || bytes[pipe] != b'|' {
                    bail!("表格竖线位置已变化，源码与模型不一致");
                }
            }
        }
        Ok(())
    }
}

impl TableRow {
    pub(super) fn editable_cell(&self, column: usize) -> Option<EditableCell> {
        let range = self.cells.get(column)?.clone();
        let mut leading_delimiters = String::new();
        if column >= self.explicit_cell_count {
            if self.explicit_cell_count == 0
                || self.pipe_after(self.explicit_cell_count - 1).is_none()
            {
                leading_delimiters.push_str(" |");
            }
            for _ in self.explicit_cell_count..column {
                leading_delimiters.push_str("  |");
            }
        }
        Some(EditableCell {
            range,
            leading_delimiters,
        })
    }

    fn pipe_before(&self, index: usize) -> Option<usize> {
        if self.has_leading_pipe {
            self.pipes.get(index).copied()
        } else if index > 0 {
            self.pipes.get(index - 1).copied()
        } else {
            None
        }
    }

    fn pipe_after(&self, index: usize) -> Option<usize> {
        self.pipes
            .get(index + usize::from(self.has_leading_pipe))
            .copied()
    }
}

fn column_insert_edit(
    row: &TableRow,
    index: usize,
    cell_text: &str,
) -> Result<Option<(Range<usize>, String)>> {
    if index > row.explicit_cell_count {
        // 短行的隐式补齐区域本来就是空单元格，插入空列无需改文本。
        return Ok(None);
    }
    if let Some(pipe) = row.pipe_before(index) {
        let at = pipe + 1;
        return Ok(Some((at..at, format!(" {cell_text} |"))));
    }
    if index == 0 {
        // 无首竖线时新空列必须自带首竖线，否则会被当作可选外侧竖线吞掉。
        let at = row.cells.first().map_or(row.range.start, |cell| cell.start);
        return Ok(Some((at..at, format!("| {cell_text} | "))));
    }
    if index == row.explicit_cell_count {
        // 无尾竖线时空列要用两侧竖线围住，否则尾竖线被当作可选外侧竖线。
        let at = row.range.end;
        let text = if cell_text.is_empty() {
            " |  |".to_string()
        } else {
            format!(" | {cell_text}")
        };
        return Ok(Some((at..at, text)));
    }
    bail!("表格行缺少第 {index} 列的分隔竖线，源码与模型不一致")
}

struct TableBuilder {
    column_count: usize,
    head: Option<(Range<usize>, Vec<Range<usize>>)>,
    head_range: Option<Range<usize>>,
    rows: Vec<(Range<usize>, Vec<Range<usize>>)>,
    row_range: Option<Range<usize>>,
    cells: Vec<Range<usize>>,
    cell_start: Option<usize>,
}

impl TableBuilder {
    fn new(column_count: usize) -> Self {
        Self {
            column_count,
            head: None,
            head_range: None,
            rows: Vec::new(),
            row_range: None,
            cells: Vec::new(),
            cell_start: None,
        }
    }

    fn start(&mut self, tag: &MarkdownTag, range: Range<usize>) {
        match tag {
            MarkdownTag::TableHead => self.head_range = Some(range),
            MarkdownTag::TableRow => self.row_range = Some(range),
            MarkdownTag::TableCell => self.cell_start = Some(range.start),
            _ => {}
        }
    }

    fn end(&mut self, tag: &MarkdownTagEnd, range: Range<usize>) {
        match tag {
            MarkdownTagEnd::TableCell => {
                if let Some(start) = self.cell_start.take() {
                    self.cells.push(start..range.end);
                }
            }
            MarkdownTagEnd::TableHead => {
                if let Some(head_range) = self.head_range.take() {
                    self.head = Some((head_range, std::mem::take(&mut self.cells)));
                }
            }
            MarkdownTagEnd::TableRow => {
                if let Some(row_range) = self.row_range.take() {
                    self.rows.push((row_range, std::mem::take(&mut self.cells)));
                }
            }
            _ => {}
        }
    }

    fn finish(self, source: &str) -> Option<MarkdownTable> {
        let (head_raw, head_cells) = self.head?;
        let header = build_row(source, head_raw.clone(), head_cells, self.column_count)?;
        if header.explicit_cell_count != self.column_count {
            return None;
        }
        // delimiter 行没有解析事件，定位在 header 行尾换行之后的那一行。
        let delimiter_start = head_raw.end;
        let delimiter_end = source
            .get(delimiter_start..)?
            .find('\n')
            .map_or(source.len(), |offset| delimiter_start + offset);
        let mut delimiter_content_end = delimiter_end;
        if delimiter_content_end > delimiter_start
            && source.as_bytes()[delimiter_content_end - 1] == b'\r'
        {
            delimiter_content_end -= 1;
        }
        let delimiter = build_delimiter_row(
            source,
            delimiter_start..delimiter_content_end,
            self.column_count,
        )?;
        let mut rows = vec![header];
        for (raw_range, raw_cells) in self.rows {
            rows.push(build_row(source, raw_range, raw_cells, self.column_count)?);
        }
        // header-only 表没有 body 行，表格末尾取 delimiter 行尾。
        let range = rows[0].range.start..rows.last()?.range.end.max(delimiter.range.end);
        if delimiter.range.start < rows[0].range.end {
            return None;
        }
        let line_ending = match source[range.clone()].find('\n') {
            Some(offset) if offset > 0 && source.as_bytes()[range.start + offset - 1] == b'\r' => {
                "\r\n"
            }
            _ => "\n",
        };
        Some(MarkdownTable {
            range,
            rows,
            column_count: self.column_count,
            delimiter,
            line_ending,
        })
    }
}

fn build_row(
    source: &str,
    raw_range: Range<usize>,
    raw_cells: Vec<Range<usize>>,
    column_count: usize,
) -> Option<TableRow> {
    let bytes = source.as_bytes();
    let mut content_end = raw_range.end;
    while content_end > raw_range.start && matches!(bytes[content_end - 1], b'\r' | b'\n') {
        content_end -= 1;
    }
    let range = table_line_content(source, raw_range.start..content_end)?;
    let mut cells = Vec::with_capacity(column_count);
    let mut explicit: Vec<Range<usize>> = Vec::new();
    for mut raw_cell in raw_cells {
        raw_cell.start = raw_cell.start.max(range.start);
        if raw_cell.start >= content_end {
            // pulldown-cmark 补齐的空单元格范围落在行尾换行之后，钳制到行尾。
            cells.push(content_end..content_end);
        } else {
            if raw_cell.end < raw_cell.start || raw_cell.end > content_end {
                return None;
            }
            cells.push(trim_range(source, raw_cell.clone()));
            explicit.push(raw_cell);
        }
    }
    if cells.len() != column_count || explicit.is_empty() {
        return None;
    }
    let mut pipes = Vec::new();
    let first = &explicit[0];
    let has_leading_pipe = if first.start == range.start {
        false
    } else if bytes[first.start - 1] == b'|' {
        pipes.push(first.start - 1);
        true
    } else {
        return None;
    };
    for pair in explicit.windows(2) {
        let pipe = pair[0].end;
        if pipe >= content_end || bytes[pipe] != b'|' || pair[1].start != pipe + 1 {
            return None;
        }
        pipes.push(pipe);
    }
    let last = explicit.last()?;
    if last.end < content_end && bytes[last.end] == b'|' {
        pipes.push(last.end);
    }
    Some(TableRow {
        range,
        cells,
        explicit_cell_count: explicit.len(),
        has_leading_pipe,
        pipes,
    })
}

fn build_delimiter_row(source: &str, range: Range<usize>, column_count: usize) -> Option<TableRow> {
    let range = table_line_content(source, range)?;
    let text = source.get(range.clone())?;
    if text.trim().is_empty() {
        return None;
    }
    let pipes: Vec<usize> = text
        .bytes()
        .enumerate()
        .filter(|(_, byte)| *byte == b'|')
        .map(|(offset, _)| range.start + offset)
        .collect();
    let mut segments = Vec::new();
    let mut start = range.start;
    for &pipe in &pipes {
        segments.push(start..pipe);
        start = pipe + 1;
    }
    segments.push(start..range.end);
    let trimmed = text.trim();
    let has_leading_pipe = trimmed.starts_with('|');
    if has_leading_pipe {
        segments.remove(0);
    }
    if trimmed.ends_with('|') {
        segments.pop();
    }
    if segments.len() != column_count {
        return None;
    }
    let mut cells = Vec::new();
    for segment in segments {
        let cell = trim_range(source, segment);
        if !is_delimiter_cell(&source[cell.clone()]) {
            return None;
        }
        cells.push(cell);
    }
    Some(TableRow {
        range,
        cells,
        explicit_cell_count: column_count,
        has_leading_pipe,
        pipes,
    })
}

fn line_start(source: &str, offset: usize) -> usize {
    source[..offset]
        .rfind('\n')
        .map_or(0, |line_end| line_end + 1)
}

fn table_line_content(source: &str, range: Range<usize>) -> Option<Range<usize>> {
    let start = line_start(source, range.start);
    let line = source.get(start..range.end)?;
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let content_start = start + indent;
    (range.start <= content_start).then_some(content_start..range.end)
}

fn is_delimiter_cell(text: &str) -> bool {
    let text = text.strip_prefix(':').unwrap_or(text);
    let text = text.strip_suffix(':').unwrap_or(text);
    !text.is_empty() && text.bytes().all(|byte| byte == b'-')
}

fn trim_range(source: &str, range: Range<usize>) -> Range<usize> {
    let text = &source[range.clone()];
    let start = range.start + (text.len() - text.trim_start().len());
    start..start + text.trim().len()
}

fn eol_len_after(source: &str, position: usize) -> usize {
    let rest = &source.as_bytes()[position..];
    if rest.starts_with(b"\r\n") {
        2
    } else if rest.starts_with(b"\n") {
        1
    } else {
        0
    }
}

fn empty_row_text(column_count: usize) -> String {
    let mut text = String::from("|");
    for _ in 0..column_count {
        text.push_str("  |");
    }
    text
}

#[cfg(test)]
#[path = "markdown_table_model_tests.rs"]
mod tests;
