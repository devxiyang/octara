//! Selection formatting and virtual document rows.

use super::*;

impl WindowRuntime {
    pub(crate) fn copy_selection(&self, world: &mut ReactiveWorld, region: NodeId) -> Option<String> {
        self.copy_selection_as(world, region, None)
    }

    pub(crate) fn copy_selection_as(
        &self,
        world: &mut ReactiveWorld,
        region: NodeId,
        kind: Option<&crate::model::input::CopyFormat>,
    ) -> Option<String> {
        use crate::model::input::CopyFormat;
        let ranges = self.tree.selected_text_ranges(region, self.tree.doc_selection(region)?)?;
        if let Some(formatted) = self.format_selection(world, region, &ranges, kind) {
            return Some(formatted);
        }
        if matches!(kind, Some(CopyFormat::Custom(_))) {
            return None;
        }
        let first = ranges.first()?.0;
        let last = ranges.last()?.0;
        let mut intersects_virtual_rows = false;
        for copy in &self.copy_rows {
            let NodeRef::Existing { id: container, .. } = copy.node else { continue };
            if !world.is_scope_alive(copy.scope) {
                continue;
            }
            let row_of = |node| {
                std::iter::successors(Some(node), |&node| self.tree.physical_parent(node))
                    .find(|&node| self.tree.physical_parent(node) == Some(container))
            };
            let (Some(first_row), Some(last_row)) = (row_of(first), row_of(last)) else {
                intersects_virtual_rows |= ranges.iter().any(|&(node, _)| self.tree.is_within(node, container));
                continue;
            };
            let markdown = copy.markdown
                && matches!(kind, Some(CopyFormat::Markdown))
                && (first_row != last_row || self.copy_selection_metadata(region, &ranges).first().is_some_and(|entry| entry.whole_row));
            if first_row == last_row && !markdown {
                continue;
            }
            let Some(rows) = (copy.call)(&mut world.read(), first_row, last_row, markdown) else {
                intersects_virtual_rows = true;
                continue;
            };
            let mut result = Vec::new();
            let mut markdown_source = String::new();
            let mut last_group = None;
            let add_endpoint = |row, result: &mut Vec<String>| {
                for (node, range) in &ranges {
                    if self.tree.is_within(*node, row) {
                        result.push(self.tree.text(*node)?.text.get(range.clone())?.to_owned());
                    }
                }
                Some(())
            };
            if !markdown {
                add_endpoint(first_row, &mut result)?;
            }
            for row in rows.ok()? {
                match row {
                    CopyRow::Unmounted(text) => result.push(text),
                    CopyRow::Markdown { group, source } if !source.is_empty() => {
                        if !markdown_source.is_empty() && (group.is_none() || group != last_group) {
                            let breaks = markdown_source
                                .chars()
                                .rev()
                                .take_while(|char| char.is_whitespace())
                                .filter(|&char| char == '\n')
                                .take(2)
                                .count();
                            markdown_source.push_str(&"\n\n"[breaks..]);
                        }
                        markdown_source.push_str(&source);
                        last_group = group;
                    }
                    CopyRow::Markdown { .. } => {}
                    CopyRow::Mounted(node) => {
                        for node in self.tree.subtree(node).filter(|&text| self.tree.selectable_in(region, text)) {
                            result.push(self.tree.text(node)?.text.to_string());
                        }
                    }
                }
            }
            if markdown {
                return Some(markdown_source);
            }
            if !markdown {
                add_endpoint(last_row, &mut result)?;
            }
            result.retain(|text| !text.is_empty());
            return Some(result.join("\n"));
        }
        if intersects_virtual_rows {
            return None;
        }
        self.tree.selected_text(region)
    }

    pub(crate) fn format_document_selection(&self, world: &mut ReactiveWorld, region: NodeId, selection: DocSelection) -> Option<String> {
        let ranges = self.tree.selected_text_ranges(region, selection)?;
        self.format_selection(world, region, &ranges, None)
    }

    pub(crate) fn copy_formats(&self, world: &ReactiveWorld, region: NodeId) -> Vec<crate::model::input::CopyFormat> {
        use crate::model::input::CopyFormat;
        let mut formats = vec![CopyFormat::Plain];
        if self.copy_rows.iter().any(|copy| {
            copy.markdown && world.is_scope_alive(copy.scope) && matches!(copy.node, NodeRef::Existing { id, .. } if id == region)
        }) {
            formats.push(CopyFormat::Markdown);
        }
        for copy in &self.copy_formats {
            if matches!(copy.node, NodeRef::Existing { id, .. } if id == region)
                && world.is_scope_alive(copy.scope)
                && let Some(format) = &copy.kind
                && !formats.contains(format)
            {
                formats.push(format.clone());
            }
        }
        formats
    }

    fn format_selection(
        &self,
        world: &mut ReactiveWorld,
        region: NodeId,
        ranges: &[(NodeId, std::ops::Range<usize>)],
        kind: Option<&crate::model::input::CopyFormat>,
    ) -> Option<String> {
        let copy = self.copy_formats.iter().rev().find(|copy| {
            copy.kind.as_ref() == kind
                && matches!(copy.node, NodeRef::Existing { id, .. } if id == region)
                && world.is_scope_alive(copy.scope)
        })?;
        let copied = self.copy_selection_metadata(region, ranges);
        (copy.format)(&mut world.read(), &copied)
    }

    fn copy_selection_metadata(&self, region: NodeId, ranges: &[(NodeId, std::ops::Range<usize>)]) -> Vec<CopiedText> {
        let mut selected = ranges
            .iter()
            .filter_map(|(node, range)| {
                let len = self.tree.text(*node)?.text.len();
                let mut outer_row = None;
                let mut logical_group = None;
                let mut rows: Vec<_> = std::iter::successors(Some(*node), |&node| self.tree.physical_parent(node))
                    .take_while(|&node| node != region)
                    .filter_map(|node| {
                        let key = self.tree.provenance(node)?.row_key.as_ref()?;
                        outer_row = Some(node);
                        if logical_group.is_none() {
                            logical_group.clone_from(&key.logical_group);
                        }
                        Some(key.to_string())
                    })
                    .collect();
                rows.reverse();
                let text = CopiedText { rows, logical_group, whole: range.start == 0 && range.end == len, whole_row: false };
                Some((outer_row, len > 0, text))
            })
            .collect::<Vec<_>>();
        for row in selected.chunk_by_mut(|a, b| a.0 == b.0) {
            let Some(root) = row[0].0 else { continue };
            if !row.iter().all(|(_, _, text)| text.whole) {
                continue;
            }
            let included = row.iter().filter(|(_, has_text, _)| *has_text).count();
            let total = self
                .tree
                .subtree(root)
                .filter(|&node| self.tree.text(node).is_some_and(|slot| !slot.text.is_empty()) && self.tree.selectable_in(region, node))
                .count();
            if included > 0 && included == total {
                for (_, _, text) in row {
                    text.whole_row = true;
                }
            }
        }
        selected.into_iter().map(|(_, _, text)| text).collect()
    }
}
