//! Pure grid operations shared by the GPUI delegate and the runtime benchmarks.
pub fn matching_rows<'a>(
    rows: usize,
    columns: usize,
    query: &str,
    display: impl Fn(usize, usize) -> &'a str,
) -> Vec<usize> {
    if query.is_empty() {
        return (0..rows).collect();
    }
    let needle = query.to_lowercase();
    let mut scratch = String::new();
    (0..rows)
        .filter(|&r| {
            (0..columns).any(|c| {
                let value = display(r, c);
                if value.is_ascii() {
                    scratch.clear();
                    scratch.push_str(value);
                    scratch.make_ascii_lowercase();
                    scratch.contains(&needle)
                } else {
                    value.to_lowercase().contains(&needle)
                }
            })
        })
        .collect()
}

fn push_field(out: &mut String, value: &str) {
    if !value.contains(['\t', '\r', '\n', '"']) {
        out.push_str(value);
        return;
    }
    out.push('"');
    for part in value.split_inclusive('"') {
        out.push_str(part);
        if part.ends_with('"') {
            out.push('"');
        }
    }
    out.push('"');
}

// Write into a single buffer, preserving the current column and filtered row order.
pub fn tsv<'a>(
    headers: &[String],
    columns: &[usize],
    rows: &[usize],
    display: impl Fn(usize, usize) -> &'a str,
) -> String {
    let mut output = String::new();
    for row in std::iter::once(None).chain(rows.iter().copied().map(Some)) {
        if row.is_some() {
            output.push('\n');
        }
        for (i, &col) in columns.iter().enumerate() {
            if i > 0 {
                output.push('\t');
            }
            push_field(
                &mut output,
                match row {
                    Some(r) => display(r, col),
                    None => &headers[col],
                },
            );
        }
    }
    output
}
