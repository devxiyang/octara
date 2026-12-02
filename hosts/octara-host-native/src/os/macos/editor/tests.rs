use super::*;
use objc2_foundation::NSMutableAttributedString;

#[test]
fn appkit_ranges_clamp_replacements_but_reject_out_of_bounds_queries() {
    let rope = EditorRope::new("A😀Z");
    assert_eq!(replacement_range(&rope, NSRange::new(1, 1)), Some(1..5));
    assert_eq!(replacement_range(&rope, NSRange::new(2, 0)), Some(1..1));
    assert_eq!(replacement_range(&rope, NSRange::new(5, 0)), Some(6..6));
    assert_eq!(replacement_range(&rope, not_found()), None);
    assert_eq!(query_range(&rope, NSRange::new(5, 0)), None);
    assert_eq!(query_range(&rope, NSRange::new(4, 1)), None);
}

#[test]
fn appkit_selector_aliases_route_to_shared_commands() {
    use EditorCommand::*;

    for (selector, expected) in [
        (b"moveWordBackwardAndModifySelection:".as_slice(), SelectWordLeft),
        (b"moveToRightEndOfLine:", MoveLineEnd),
        (b"moveToEndOfDocumentAndModifySelection:", SelectDocumentEnd),
        (b"deleteToBeginningOfLine:", DeleteToLineStart),
        (b"deleteBackwardByDecomposingPreviousCharacter:", DeleteBackward),
        (b"insertLineBreak:", InsertNewline),
        (b"pasteAsPlainText:", Paste),
        (b"undo:", Undo),
        (b"redo:", Redo),
    ] {
        assert_eq!(selector_command(selector), Some(expected));
    }
    assert_eq!(selector_command(b"cancelOperation:"), None);
    assert_eq!(selector_command(b"insertTab:"), None);
}

#[test]
fn appkit_paragraph_selectors_use_document_breaks_and_directional_selection() {
    use ParagraphChange::*;

    let text = "prev\n你好 paragraph with soft wraps\r\nnext";
    let caret = text.find("soft").unwrap();
    let start = text.find('你').unwrap();
    let end = text.find('\r').unwrap();
    assert_eq!(selector_command(b"moveToBeginningOfParagraph:"), None);
    assert_eq!(selector_command(b"moveToEndOfParagraphAndModifySelection:"), None);
    assert_eq!(selector_command(b"deleteToBeginningOfParagraph:"), None);
    assert_eq!(paragraph_change(b"moveToBeginningOfParagraph:", text, (caret, caret)), Some(Select((start, start))));
    assert_eq!(paragraph_change(b"moveToEndOfParagraph:", text, (caret, caret)), Some(Select((end, end))));
    assert_eq!(paragraph_change(b"moveToBeginningOfParagraphAndModifySelection:", text, (end, caret)), Some(Select((end, start))));
    assert_eq!(paragraph_change(b"moveToEndOfParagraphAndModifySelection:", text, (start, caret)), Some(Select((start, end))));
    assert_eq!(paragraph_change(b"deleteToBeginningOfParagraph:", text, (caret, caret)), Some(Delete(start..caret)));
    assert_eq!(paragraph_change(b"deleteToEndOfParagraph:", text, (caret, caret)), Some(Delete(caret..end)));
    assert_eq!(paragraph_change(b"deleteToBeginningOfParagraph:", text, (end, caret)), Some(Delete(caret..end)));
    assert_eq!(paragraph_change(b"deleteToBeginningOfParagraph:", text, (start, start)), Some(Select((start, start))));
}

#[test]
fn appkit_marked_attributes_keep_clause_boundaries_and_active_style() {
    objc2::rc::autoreleasepool(|_| {
        let text = "你😀好!";
        let attrs = NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), &NSString::from_str(text));
        let [segment, underline] = marked_attributes();
        let inactive = NSNumber::numberWithInteger(NSUnderlineStyle::Single.bits());
        let active = NSNumber::numberWithInteger((NSUnderlineStyle::Thick | NSUnderlineStyle::PatternDot).bits());
        let double_underlined = NSNumber::numberWithInteger(NSUnderlineStyle::Double.bits());
        // SAFETY: All ranges are within the string and these attributes accept NSNumber.
        unsafe {
            attrs.addAttribute_value_range(segment, &NSNumber::numberWithInteger(0), NSRange::new(0, 1));
            attrs.addAttribute_value_range(segment, &NSNumber::numberWithInteger(1), NSRange::new(1, 2));
            attrs.addAttribute_value_range(underline, &inactive, NSRange::new(0, 3));
            attrs.addAttribute_value_range(underline, &active, NSRange::new(3, 1));
            attrs.addAttribute_value_range(underline, &double_underlined, NSRange::new(4, 1));
        }
        let rope = EditorRope::new(text);
        assert_eq!(
            marked_clauses(&attrs, &rope).collect::<Vec<_>>(),
            [
                MarkedClause { range: 0..3, style: ClauseStyle::Clause },
                MarkedClause { range: 3..7, style: ClauseStyle::Clause },
                MarkedClause { range: 7..10, style: ClauseStyle::ActiveClause },
                MarkedClause { range: 10..11, style: ClauseStyle::ActiveClause },
            ]
        );
    });
}
