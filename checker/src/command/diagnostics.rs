//! Retain a short, machine-readable error list and preserve rustc's full terminal output

use std::{fs::File, io::BufReader, num::NonZeroU32, path::Path};

use cargo_metadata::{
    Message,
    diagnostic::{Diagnostic, DiagnosticLevel, DiagnosticSpan},
};

use crate::{
    graph::SourceLocation,
    report::{CompilerError, CompilerErrors},
};

const LIMIT: usize = 5;

fn position(span: &DiagnosticSpan) -> Option<SourceLocation> {
    Some(SourceLocation {
        file: span.file_name.clone(),
        line: NonZeroU32::new(span.line_start.try_into().ok()?)?,
        column: NonZeroU32::new(span.column_start.try_into().ok()?)?,
    })
}

pub(super) fn render(message: &Diagnostic) {
    if let Some(text) = &message.rendered {
        super::print_error(text);
    } else {
        super::print_error(&format!("{}\n", message.message));
    }
}

/// A missing or interrupted stream must not hide the original process error
pub(super) fn failure(path: &Path) -> Option<CompilerErrors> {
    let file = File::open(path).ok()?;
    let mut errors = Vec::new();
    let mut remaining = 0;
    for event in Message::parse_stream(BufReader::new(file)) {
        let Ok(Message::CompilerMessage(event)) = event else {
            continue;
        };
        let message = event.message;
        render(&message);
        if !matches!(message.level, DiagnosticLevel::Error | DiagnosticLevel::Ice)
            || message.message.starts_with("aborting due to ")
        {
            continue;
        }
        if errors.len() == LIMIT {
            remaining += 1;
            continue;
        }
        let location = message
            .spans
            .iter()
            .find(|span| span.is_primary)
            .or_else(|| message.spans.first())
            .and_then(position);
        errors.push(CompilerError {
            package_id: event.package_id.repr,
            code: message.code.map(|code| code.code),
            location,
            message: message.message,
        });
    }
    (!errors.is_empty()).then_some(CompilerErrors { errors, remaining })
}
