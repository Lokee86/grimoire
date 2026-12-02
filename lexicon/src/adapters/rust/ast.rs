use std::ops::Range;
use std::sync::Arc;
use tree_sitter::{Node, Point, Tree, TreeCursor};

#[derive(Clone, Copy)]
pub(crate) struct Position {
    pub(crate) line: usize,
    pub(crate) column: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Span {
    pub(crate) start: Position,
    pub(crate) end: Position,
}

impl Span {
    pub(crate) fn start(self) -> Position {
        self.start
    }

    pub(crate) fn end(self) -> Position {
        self.end
    }
}

pub(crate) struct ParsedSource {
    text: Arc<String>,
    tree: Tree,
}

impl ParsedSource {
    pub(crate) fn new(text: String, tree: Tree) -> Self {
        Self {
            text: Arc::new(text),
            tree,
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn root(&self) -> Ast<'_> {
        Ast {
            node: self.tree.root_node(),
            source: self.text(),
        }
    }

    pub(crate) fn parse_range(&self, range: Range<usize>) -> anyhow::Result<Arc<Self>> {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&tree_sitter_rust::LANGUAGE.into())?;
        parser.set_included_ranges(&[tree_sitter::Range {
            start_byte: range.start,
            end_byte: range.end,
            start_point: point_at(self.text(), range.start),
            end_point: point_at(self.text(), range.end),
        }])?;
        let tree = parser
            .parse(self.text(), None)
            .ok_or_else(|| anyhow::anyhow!("failed to parse Rust macro item range"))?;
        Ok(Arc::new(Self {
            text: Arc::clone(&self.text),
            tree,
        }))
    }
}

fn point_at(source: &str, offset: usize) -> Point {
    let prefix = &source.as_bytes()[..offset];
    let row = prefix.iter().filter(|&&byte| byte == b'\n').count();
    let column = prefix
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(offset, |index| offset - index - 1);
    Point::new(row, column)
}

#[derive(Clone)]
pub(crate) struct NodeRef {
    source: Arc<ParsedSource>,
    range: Range<usize>,
    kind_id: u16,
}

impl NodeRef {
    pub(crate) fn new(source: &Arc<ParsedSource>, node: Ast<'_>) -> Self {
        Self {
            source: Arc::clone(source),
            range: node.range(),
            kind_id: node.node.kind_id(),
        }
    }

    pub(crate) fn with_node(&self, node: Ast<'_>) -> Self {
        Self::new(&self.source, node)
    }

    pub(crate) fn node(&self) -> Ast<'_> {
        let root = self.source.root();
        let mut node = root
            .node
            .descendant_for_byte_range(self.range.start, self.range.end)
            .expect("recorded Rust syntax range belongs to its source");
        while node.kind_id() != self.kind_id || node.byte_range() != self.range {
            node = node.parent().expect("recorded Rust syntax node exists");
        }
        root.with_node(node)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Ast<'a> {
    node: Node<'a>,
    source: &'a str,
}

impl<'a> Ast<'a> {
    fn with_node(self, node: Node<'a>) -> Self {
        Self { node, ..self }
    }

    pub(crate) fn has_error(self) -> bool {
        self.node.has_error()
    }

    pub(crate) fn is_missing(self) -> bool {
        self.node.is_missing()
    }

    pub(crate) fn kind(self) -> &'static str {
        self.node.kind()
    }

    pub(crate) fn text(self) -> &'a str {
        &self.source[self.range()]
    }

    pub(crate) fn range(self) -> Range<usize> {
        self.node.byte_range()
    }

    pub(crate) fn span(self) -> Span {
        Span {
            start: self.position(self.node.start_position(), self.node.start_byte()),
            end: self.position(self.node.end_position(), self.node.end_byte()),
        }
    }

    fn position(self, point: Point, byte: usize) -> Position {
        let line_start = byte - point.column;
        let prefix = &self.source.as_bytes()[line_start..byte];
        Position {
            line: point.row + 1,
            column: prefix.iter().filter(|&&byte| byte & 0xc0 != 0x80).count(),
        }
    }

    pub(crate) fn field(self, field: &str) -> Option<Self> {
        self.node
            .child_by_field_name(field)
            .filter(|node| !node.is_missing())
            .map(|node| self.with_node(node))
    }

    pub(crate) fn field_name(self) -> Option<&'static str> {
        let parent = self.node.parent()?;
        let mut cursor = parent.walk();
        if !cursor.goto_first_child() {
            return None;
        }
        loop {
            if cursor.node() == self.node {
                return cursor.field_name();
            }
            if !cursor.goto_next_sibling() {
                return None;
            }
        }
    }

    pub(crate) fn parent(self) -> Option<Self> {
        self.node.parent().map(|node| self.with_node(node))
    }

    pub(crate) fn previous_named_sibling(self) -> Option<Self> {
        self.node
            .prev_named_sibling()
            .map(|node| self.with_node(node))
    }

    pub(crate) fn children(self) -> impl Iterator<Item = Self> + 'a {
        self.raw_children()
            .filter(|child| child.node.is_named() && !child.node.is_extra() && !child.is_missing())
    }

    pub(crate) fn tokens(self) -> impl Iterator<Item = Self> + 'a {
        self.raw_children()
            .filter(|child| !child.node.is_extra() && !child.is_missing())
    }

    pub(crate) fn raw_children(self) -> impl Iterator<Item = Self> + 'a {
        Children {
            parent: self,
            cursor: self.node.walk(),
            started: false,
            exhausted: false,
        }
    }

    pub(crate) fn normalized(self) -> String {
        let mut result = String::new();
        self.write_tokens(&mut result, "");
        result
    }

    pub(crate) fn spaced(self) -> String {
        let mut result = String::new();
        self.write_tokens(&mut result, " ");
        result
    }

    fn write_tokens(self, result: &mut String, separator: &str) {
        if self.node.is_missing() {
            return;
        }
        if self.node.child_count() == 0
            || matches!(
                self.kind(),
                "string_literal" | "raw_string_literal" | "char_literal" | "lifetime"
            )
        {
            if !result.is_empty()
                && !matches!(self.kind(), ")" | "]")
                && !result.ends_with(['(', '['])
            {
                result.push_str(separator);
            }
            result.push_str(self.text());
        } else {
            for child in self.tokens() {
                child.write_tokens(result, separator);
            }
        }
    }
}

struct Children<'a> {
    parent: Ast<'a>,
    cursor: TreeCursor<'a>,
    started: bool,
    exhausted: bool,
}

impl<'a> Iterator for Children<'a> {
    type Item = Ast<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.exhausted {
            return None;
        }
        let found = if self.started {
            self.cursor.goto_next_sibling()
        } else {
            self.started = true;
            self.cursor.goto_first_child()
        };
        self.exhausted = !found;
        found.then(|| self.parent.with_node(self.cursor.node()))
    }
}
