mod atomic;
mod atomic_matrix;
mod channels;
mod collections;
mod concurrent;
mod latency;
mod spin_cell;
mod sync;
mod watch_guard_mut;

use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::io::{self, Write as _};
use std::path::Path;
use std::time::Instant;

const TRIALS: usize = 7;
const FAST: usize = 100_000;
const BATCH: usize = 256;
const SIZE: usize = 256;
const COMPETITOR_LIBRARIES: [&str; 5] = ["std", "Crossbeam", "DashMap", "parking_lot", "spin"];
const RESULTS_START: &str = "<!-- BEGIN BENCHMARK RESULTS -->";
const RESULTS_END: &str = "<!-- END BENCHMARK RESULTS -->";

fn repeat<S, R>(count: usize, setup: impl FnOnce() -> S, op: impl Fn(&mut S, usize) -> R) -> f64 {
    let mut state = setup();
    let start = Instant::now();
    for index in 0..count {
        black_box(op(black_box(&mut state), index));
    }
    start.elapsed().as_secs_f64() * 1e9 / count as f64
}

fn batch<S, R>(count: usize, setup: impl Fn() -> S, op: impl Fn(&mut S, usize) -> R) -> f64 {
    let mut states: Vec<_> = (0..count).map(|_| setup()).collect();
    let start = Instant::now();
    for (index, state) in states.iter_mut().enumerate() {
        black_box(op(black_box(state), index));
    }
    start.elapsed().as_secs_f64() * 1e9 / count as f64
}

fn median(samples: &mut [f64; TRIALS]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[TRIALS / 2]
}

type Measurement<'a, Output = f64> = (&'static str, &'a dyn Fn() -> Output);

struct Row {
    component: &'static str,
    operation: String,
    workload: String,
    unit: &'static str,
    crossync: f64,
    competitors: Vec<(&'static str, f64)>,
}

#[derive(Default)]
struct Report {
    rows: Vec<Row>,
    filters: Vec<String>,
}

struct Component<'a> {
    report: &'a mut Report,
    name: &'static str,
}

impl Report {
    fn component(&mut self, name: &'static str) -> Component<'_> {
        Component { report: self, name }
    }

    fn write_raw(&self, mut output: impl io::Write) -> io::Result<()> {
        writeln!(
            output,
            "component\toperation\tworkload\tunit\tlibrary\timplementation\tmedian"
        )?;
        for row in &self.rows {
            let implementations = std::iter::once(("crossync", "crossync", row.crossync)).chain(
                row.competitors
                    .iter()
                    .map(|&(name, median)| (competitor_library(name), name, median)),
            );
            for (library, implementation, median) in implementations {
                writeln!(
                    output,
                    "{}\t{}\t{}\t{}\t{library}\t{implementation}\t{median}",
                    row.component, row.operation, row.workload, row.unit
                )?;
            }
        }
        output.flush()
    }

    fn markdown_table(mut self) -> String {
        self.rows.sort_by_key(|row| row.component);
        let mut table = format!(
            "| crossync component | Workload | crossync | Comparison | {} |\n| --- | --- | ---: | --- |{}\n",
            COMPETITOR_LIBRARIES.join(" | "),
            " --- |".repeat(COMPETITOR_LIBRARIES.len()),
        );
        for Row {
            component,
            operation,
            workload,
            unit,
            crossync,
            competitors,
        } in self.rows
        {
            let workload = workload.replace('<', "&lt;");
            let (metric, unit) = unit
                .strip_prefix("p99 ")
                .map_or(("", unit), |unit| (" (p99)", unit));
            let operation = operation.replace(" / ", "` / `");
            let crossync_time = format!("{crossync:.2}");
            let best = competitors.iter().map(|&(_, time)| time).reduce(f64::min);
            let comparison = match best {
                Some(best) if unit != "retries/item" && crossync_time != format!("{best:.2}") => {
                    if crossync < best {
                        "[faster]"
                    } else {
                        "[slower]"
                    }
                }
                _ => "—",
            };
            write!(
                table,
                "| `{component}` | `{operation}` · {workload}{metric} | {crossync_time} {unit} | {comparison} |"
            )
            .unwrap();
            for library in COMPETITOR_LIBRARIES {
                let cell = competitors
                    .iter()
                    .filter(|(name, _)| competitor_library(name) == library)
                    .map(|(name, value)| {
                        let label = name
                            .strip_prefix(library)
                            .and_then(|suffix| suffix.strip_prefix(' '))
                            .unwrap_or(name);
                        format!("`{label}` {value:.2} {unit}")
                    })
                    .collect::<Vec<_>>()
                    .join("<br>");
                write!(table, " {} |", if cell.is_empty() { "—" } else { &cell }).unwrap();
            }
            table.push('\n');
        }
        table
    }
}

fn update_markdown(path: &Path, table: &str) -> io::Result<()> {
    let document = fs::read_to_string(path)?;
    let (before, previous, after) = document
        .split_once(RESULTS_START)
        .and_then(|(before, rest)| {
            let (previous, after) = rest.split_once(RESULTS_END)?;
            Some((before, previous, after))
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing benchmark markers"))?;

    let mut section = format!(
        "\n\nCrossync {} · {}/{}. Median of {TRIALS} trials after one warm-up.\n\n{table}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    if previous.starts_with("\r\n") {
        section = section.replace('\n', "\r\n");
    }

    let temporary = path.with_extension(format!("md.{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&temporary)?;
    let result = write!(file, "{before}{RESULTS_START}{section}{RESULTS_END}{after}");
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn competitor_library(name: &str) -> &'static str {
    let kind = name.strip_prefix("Arc<").unwrap_or(name);
    match kind.split([' ', '<', '>']).next() {
        Some("std" | "Mutex") => "std",
        Some("Crossbeam" | "ArrayQueue") => "Crossbeam",
        Some("DashMap") => "DashMap",
        Some("parking_lot") => "parking_lot",
        Some("spin") => "spin",
        _ => panic!("Unknown competitor library for {name}"),
    }
}

impl Component<'_> {
    fn measure(
        &mut self,
        operation: &str,
        workload: &str,
        crossync: &dyn Fn() -> f64,
        baselines: &[Measurement<'_>],
    ) {
        self.measure_in(operation, workload, "ns/op", crossync, baselines);
    }

    fn measure_in(
        &mut self,
        operation: &str,
        workload: &str,
        unit: &'static str,
        crossync: &dyn Fn() -> f64,
        baselines: &[Measurement<'_>],
    ) {
        let wrapped: Vec<_> = baselines
            .iter()
            .map(|&(name, measure)| (name, move || [measure()]))
            .collect();
        let wrapped: Vec<Measurement<'_, [f64; 1]>> = wrapped
            .iter()
            .map(|(name, measure)| (*name, measure as &dyn Fn() -> [f64; 1]))
            .collect();
        self.measure_many(workload, [(operation, unit)], &|| [crossync()], &wrapped);
    }

    fn measure_many<const N: usize>(
        &mut self,
        workload: &str,
        metrics: [(&str, &'static str); N],
        crossync: &dyn Fn() -> [f64; N],
        baselines: &[Measurement<'_, [f64; N]>],
    ) {
        let matches = |(operation, unit)| {
            let fields = [self.name, operation, workload, unit];
            self.report
                .filters
                .iter()
                .all(|filter| fields.iter().any(|field| field.contains(filter)))
        };
        let selected = metrics.map(matches);
        if !selected.contains(&true) {
            return;
        }
        let implementations = std::iter::once(("crossync", crossync))
            .chain(baselines.iter().copied())
            .collect::<Vec<_>>();
        let mut samples = vec![[[0.0; TRIALS]; N]; implementations.len()];
        for (_, measure) in &implementations {
            black_box(measure());
        }
        for trial in 0..TRIALS {
            for offset in 0..implementations.len() {
                let index = (trial + offset) % implementations.len();
                for (samples, value) in samples[index].iter_mut().zip(implementations[index].1()) {
                    samples[trial] = value;
                }
            }
        }
        for (metric, ((operation, unit), selected)) in metrics.into_iter().zip(selected).enumerate()
        {
            if selected {
                let competitors = implementations[1..]
                    .iter()
                    .zip(&mut samples[1..])
                    .map(|((name, _), values)| (*name, median(&mut values[metric])))
                    .collect();
                self.report.rows.push(Row {
                    component: self.name,
                    operation: operation.to_owned(),
                    workload: workload.to_owned(),
                    unit,
                    crossync: median(&mut samples[0][metric]),
                    competitors,
                });
            }
        }
    }
}

macro_rules! case {
    ($component:expr, $api:expr, $workload:expr, $method:ident($count:expr), $setup:expr => $operation:expr
        $(, $name:expr, $other_setup:expr => $other_operation:expr)* $(,)?) => {
        $component.measure(
            $api,
            $workload,
            &|| $crate::$method($count, $setup, $operation),
            &[$(($name, &|| $crate::$method($count, $other_setup, $other_operation))),*],
        )
    };
}

use case;

fn main() -> io::Result<()> {
    let mut filters: Vec<_> = std::env::args().skip(1).collect();
    let is_benchmark = filters.iter().any(|arg| arg == "--bench");
    let raw = filters.iter().any(|arg| arg == "--raw");
    filters.retain(|arg| !matches!(arg.as_str(), "--bench" | "--raw"));
    let update_report = is_benchmark && !raw && filters.is_empty();
    let mut report = Report {
        filters,
        ..Report::default()
    };
    atomic::run(&mut report);
    atomic_matrix::run(&mut report);
    collections::run(&mut report);
    sync::run(&mut report);
    channels::run(&mut report);
    concurrent::run(&mut report);
    spin_cell::run(&mut report);
    watch_guard_mut::run(&mut report);
    assert!(!report.rows.is_empty(), "no workloads matched the filters");
    if raw {
        return report.write_raw(io::BufWriter::new(io::stdout().lock()));
    }
    let table = report.markdown_table();
    if update_report {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/benchmarks.md");
        update_markdown(&path, &table).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("could not update {}: {error}", path.display()),
            )
        })?;
        eprintln!("Updated {}", path.display());
    }
    print!("## Results\n\n{table}");
    Ok(())
}
