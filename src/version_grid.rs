use std::fmt::Write;

/// Format versions in manifest order, retaining their type or installation status.
pub(crate) fn format_version_grid(versions: &[(String, String, bool)], width: usize) -> String {
    if versions.is_empty() {
        return String::new();
    }

    let cells: Vec<_> = versions
        .iter()
        .map(|(id, kind, _)| format!("{id} [{kind}]"))
        .collect();
    let widths: Vec<_> = cells.iter().map(|cell| cell.chars().count()).collect();
    let gap = 2;
    let min_width = *widths.iter().min().unwrap();
    let mut columns = (width.saturating_add(gap) / min_width.saturating_add(gap))
        .max(1)
        .min(cells.len());
    let column_widths = loop {
        let mut column_widths = vec![0; columns];
        for (index, &cell_width) in widths.iter().enumerate() {
            let col = index % columns;
            column_widths[col] = column_widths[col].max(cell_width);
        }
        let total = column_widths.iter().sum::<usize>() + gap * (columns - 1);
        if total <= width || columns == 1 {
            break column_widths;
        }
        columns -= 1;
    };

    let mut output = String::new();
    for (index, cell) in cells.iter().enumerate() {
        let col = index % columns;
        if versions[index].2 {
            write!(
                output,
                "{}",
                console::Style::new()
                    .green()
                    .force_styling(true)
                    .apply_to(cell)
            )
            .unwrap();
        } else {
            output.push_str(cell);
        }
        if col + 1 == columns || index + 1 == cells.len() {
            output.push('\n');
        } else {
            let padding = column_widths[col] - widths[index] + gap;
            write!(output, "{:padding$}", "").unwrap();
        }
    }
    output
}

pub(crate) fn print_version_grid(versions: &[(String, String, bool)]) {
    let width = usize::from(console::Term::stdout().size().1);
    print!("{}", format_version_grid(versions, width));
}

#[cfg(test)]
mod tests {
    use super::format_version_grid;

    fn entries(items: &[(&str, &str)]) -> Vec<(String, String, bool)> {
        items
            .iter()
            .map(|(id, kind)| ((*id).into(), (*kind).into(), false))
            .collect()
    }

    #[test]
    fn empty_list_has_no_output() {
        assert_eq!(format_version_grid(&[], 80), "");
    }

    #[test]
    fn grid_preserves_order_and_distinguishes_types() {
        let versions = entries(&[
            ("1.21", "release"),
            ("24w01a", "snapshot"),
            ("1.20", "release"),
        ]);
        assert_eq!(
            format_version_grid(&versions, 33),
            "1.21 [release]  24w01a [snapshot]\n1.20 [release]\n"
        );
    }

    #[test]
    fn installed_cells_are_green_without_changing_grid_alignment() {
        let mut versions = entries(&[
            ("a", "release"),
            ("b", "release"),
            ("long", "release"),
            ("d", "release"),
        ]);
        versions[0].2 = true;
        versions[2].2 = true;
        let green = console::Style::new().green().force_styling(true);
        assert_eq!(
            format_version_grid(&versions, 30),
            format!(
                "{}     b [release]\n{}  d [release]\n",
                green.apply_to("a [release]"),
                green.apply_to("long [release]")
            )
        );
    }

    #[test]
    fn narrow_width_keeps_long_cells_intact() {
        let versions = entries(&[("long-version", "automatic"), ("1.2", "manual")]);
        assert_eq!(
            format_version_grid(&versions, 1),
            "long-version [automatic]\n1.2 [manual]\n"
        );
    }

    #[test]
    fn columns_align_using_the_widest_cell_in_each_column() {
        let versions = entries(&[
            ("a", "release"),
            ("b", "release"),
            ("long", "release"),
            ("d", "release"),
        ]);
        assert_eq!(
            format_version_grid(&versions, 30),
            "a [release]     b [release]\nlong [release]  d [release]\n"
        );
    }
}
