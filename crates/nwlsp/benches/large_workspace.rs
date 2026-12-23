//! Reproducible large-workspace and invalidation benchmark.
//!
//! This intentionally uses only the public analysis API. Besides reporting
//! timings, it asserts the architectural property the benchmark is meant to
//! protect: editing one detached compilation root must not execute semantic
//! queries for an unrelated root or grow the VFS/project graph.

// This is a harness-less benchmark: setup failures must abort the run and
// the final measurement is intentionally printed for the caller to capture.
// Scope these exceptions to the benchmark rather than weakening library
// lints.
#![allow(
    clippy::expect_used,
    clippy::explicit_counter_loop,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::print_stdout
)]

use std::{env, path::Path, time::Instant};

use nwlsp::{
    Analysis, AnalysisHost, Change,
    analysis::{RootContextId, semantic_query_stats},
};

fn context_for_root(analysis: &Analysis, path: &Path) -> RootContextId {
    let file_id = analysis
        .vfs()
        .file_for_path(path)
        .unwrap_or_else(|| panic!("missing benchmark source {}", path.display()))
        .id();
    analysis
        .root_contexts()
        .find(|context| {
            analysis
                .projects()
                .project(context.project_id())
                .is_some_and(|project| {
                    project
                        .compilation_roots()
                        .iter()
                        .any(|root| root.root_file() == file_id)
                })
        })
        .unwrap_or_else(|| panic!("missing benchmark root {}", path.display()))
}

fn setting(name: &str, default: usize) -> usize {
    env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|value| *value > 1)
        .unwrap_or(default)
}

fn main() {
    // Cargo executes harness-less benchmarks while enumerating `--all-targets`
    // tests. Keep ordinary correctness suites fast; `cargo bench` invokes the
    // workload without this libtest compatibility flag.
    if env::args().any(|argument| argument == "--test") {
        return;
    }
    let file_count = setting("NWLSP_BENCH_FILES", 256);
    let edit_count = setting("NWLSP_BENCH_EDITS", 512);
    let directory = tempfile::tempdir().expect("benchmark directory");
    let paths = (0..file_count)
        .map(|index| directory.path().join(format!("root_{index:05}.nss")))
        .collect::<Vec<_>>();

    let mut host = AnalysisHost::new();
    let mut initial = Change::new();
    for (index, path) in paths.iter().enumerate() {
        initial.set_overlay(
            path.clone(),
            1,
            format!(
                "int helper_{index}(int value) {{ return value + {index}; }}\nvoid main() {{ int \
                 result = helper_{index}({index}); }}\n"
            )
            .into_bytes(),
        );
    }
    let started = Instant::now();
    host.apply_change(initial).expect("initial workspace");
    let discovery_elapsed = started.elapsed();

    let analysis = host.analysis();
    let contexts = paths
        .iter()
        .map(|path| context_for_root(&analysis, path))
        .collect::<Vec<_>>();
    let started = Instant::now();
    for context in &contexts {
        analysis
            .semantic_context(*context)
            .expect("semantic query")
            .expect("benchmark root context");
    }
    let cold_semantics_elapsed = started.elapsed();
    let stable_context = *contexts.last().expect("stable benchmark root");
    let stable_path = paths.last().expect("stable benchmark path").clone();
    let original_file_count = analysis.vfs().files().count();
    let original_project_count = analysis.projects().projects().count();
    drop(analysis);

    let before_stable = semantic_query_stats();
    let mut revision = 2_u64;
    let started = Instant::now();
    for edit in 0..edit_count {
        let mut change = Change::new();
        change.set_overlay(
            paths[0].clone(),
            revision,
            format!("void main() {{ int revision = {edit}; }}\n").into_bytes(),
        );
        host.apply_change(change).expect("rapid benchmark edit");
        revision += 1;
    }
    let edit_elapsed = started.elapsed();

    let current = host.analysis();
    assert_eq!(
        current.vfs().files().count(),
        original_file_count,
        "repeated edits grew the physical VFS"
    );
    assert_eq!(
        current.projects().projects().count(),
        original_project_count,
        "repeated edits grew the project graph"
    );
    assert_eq!(context_for_root(&current, &stable_path), stable_context);
    current
        .semantic_context(stable_context)
        .expect("stable semantic query")
        .expect("stable root context");
    let after_stable = semantic_query_stats();
    assert_eq!(
        after_stable.contexts, before_stable.contexts,
        "editing one file invalidated an unrelated semantic root"
    );

    println!(
        "nwlsp large-workspace: files={file_count} edits={edit_count} discovery={:?} \
         cold_semantics={:?} rapid_edits={:?}",
        discovery_elapsed, cold_semantics_elapsed, edit_elapsed
    );
}
