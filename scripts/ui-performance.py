#!/usr/bin/env python3
"""Compare opt-in CPU UI benchmarks on one machine; never accesses a user database."""
import argparse
import datetime
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import tempfile

BENCHMARKS = (
    'wide_grid_scroll_frame_benchmark',
    'wide_workspace_selection_frame_benchmark',
    'populated_sidebar_frame_benchmark',
)
EXPECTED = {
    *(f'grid/{direction} {device}/{metric}' for direction in ('vertical', 'horizontal')
      for device in ('precise', 'mouse') for metric in ('layout', 'wheel_layout', 'tessellation')),
    *(f'workspace/{columns}/{inspector}' for columns in (12, 120) for inspector in ('false', 'true')),
    *(f'sidebar/{count}' for count in (20, 200, 2000)),
}
NUMBER = r'([0-9]+(?:\.[0-9]+)?)'


def parse_output(output):
    structured, legacy = {}, {}
    grid = None
    for line in output.splitlines():
        if 'RUSTABLE_UI_BENCH ' in line:
            # libtest may prefix the first output line with the test name.
            record = json.loads(line.split('RUSTABLE_UI_BENCH ', 1)[1])
            name = record['name']
            if name in structured:
                raise ValueError(f'duplicate benchmark: {name}')
            structured[name] = record
        match = re.search(r'wide grid (.+) CPU frame ms: p50=' + NUMBER + r' p95=' + NUMBER, line)
        if match:
            grid = match[1]
            legacy[f'grid/{grid}/layout'] = {'p50': float(match[2]), 'p95': float(match[3])}
        match = re.search(r'wheel-event layout p95=' + NUMBER + r' ms; tessellation p95=' + NUMBER, line)
        if match:
            if grid is None:
                raise ValueError('grid detail without grid name')
            legacy[f'grid/{grid}/wheel_layout'] = {'p95': float(match[1])}
            legacy[f'grid/{grid}/tessellation'] = {'p95': float(match[2])}
        match = re.search(r'workspace selection (\d+) columns inspector=(true|false): CPU layout\+tessellation p50=' + NUMBER + r' p95=' + NUMBER, line)
        if match:
            legacy[f'workspace/{match[1]}/{match[2]}'] = {'p50': float(match[3]), 'p95': float(match[4])}
        match = re.search(r'sidebar (\d+) objects p50=' + NUMBER + r' p95=' + NUMBER, line)
        if match:
            legacy[f'sidebar/{match[1]}'] = {'p50': float(match[2]), 'p95': float(match[3])}
    records = structured or legacy
    # An old revision has only rounded p50/p95 logs. Do not invent tail samples.
    for name, record in records.items():
        for metric in ('p50', 'p95', 'p99', 'max'):
            if metric in record and (not math.isfinite(record[metric]) or record[metric] <= 0):
                raise ValueError(f'invalid or insufficiently precise {metric}: {name}')
    return records


def compare(base_runs, head_runs):
    if len(base_runs) != len(head_runs) or len(base_runs) < 5:
        raise ValueError('at least five paired runs required')
    for run in base_runs + head_runs:
        if set(run) != EXPECTED:
            raise ValueError(f'benchmark coverage changed: missing={EXPECTED-set(run)}, extra={set(run)-EXPECTED}')
    result = []
    for name in sorted(EXPECTED):
        base = [run[name]['p95'] for run in base_runs]
        head = [run[name]['p95'] for run in head_runs]
        b, h = statistics.median(base), statistics.median(head)
        ratios = [after / before for before, after in zip(base, head)]
        def spread(values):
            median = statistics.median(values)
            return statistics.median(abs(value - median) for value in values) / median
        noisy = max(spread(base), spread(head), spread(ratios)) > 0.10
        slower = sum(ratio > 1.10 for ratio in ratios)
        if h > b * 1.10 and slower >= math.ceil(len(ratios) * 0.8) and not noisy:
            status = 'regression'
        elif noisy or h > b * 1.10:
            status = 'inconclusive'
        else:
            status = 'pass'
        result.append(dict(name=name, base_p95_ms=b, head_p95_ms=h,
                           change_percent=(h / b - 1) * 100, status=status,
                           slower_pairs=slower, paired_ratios=ratios))
    return result


def run(command, cwd, **kwargs):
    return subprocess.run(command, cwd=cwd, check=True, text=True, **kwargs)


def build(source, target, logs, label):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    log = logs / f'{label}-build.log'
    with log.open('w') as output:
        try:
            completed = run(['mise', 'exec', '--', 'cargo', 'test', '--locked', '--release', '--lib',
                             '--no-run', '--message-format=json'], source, env=env,
                            stdout=subprocess.PIPE, stderr=output)
        except subprocess.CalledProcessError as error:
            # Cargo puts compiler diagnostics on stdout in JSON mode. Preserve
            # them on failure too, so baseline failures can be investigated.
            for line in (error.stdout or '').splitlines():
                try:
                    message = json.loads(line)
                except json.JSONDecodeError:
                    continue
                rendered = message.get('message', {}).get('rendered')
                if rendered:
                    output.write(rendered)
            raise
    executable = None
    for line in completed.stdout.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (message.get('reason') == 'compiler-artifact' and message.get('executable')
                and message.get('target', {}).get('name') == 'rustable'
                and message.get('profile', {}).get('test')):
            executable = message['executable']
    if not executable:
        raise RuntimeError(f'no library test executable found; see {log}')
    destination = logs / (label + ('-tests.exe' if os.name == 'nt' else '-tests'))
    shutil.copy2(executable, destination)
    return destination


def measure(binary, source, logs, label, iteration):
    records = {}
    for benchmark in BENCHMARKS:
        completed = run([str(binary), benchmark, '--ignored', '--nocapture', '--test-threads=1'],
                        source, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        (logs / f'{label}-{iteration}-{benchmark}.log').write_text(completed.stdout)
        parsed = parse_output(completed.stdout)
        if records.keys() & parsed.keys():
            raise ValueError('duplicate benchmark cases')
        records.update(parsed)
    if set(records) != EXPECTED:
        raise ValueError(f'{label}: expected all {len(EXPECTED)} benchmark cases; got {len(records)}')
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--structure', action='store_true', help='Compare only identical Structure content/search/scroll workloads on both revisions')
    parser.add_argument('--csv-preview', action='store_true', help='Include identical CSV mapping/scrolling workloads on both revisions')
    parser.add_argument('--native-clicks', action='store_true', help='Compare shared editor and connection-list click input, including after idle')
    parser.add_argument('--query-protection', action='store_true', help='Compare query confirmation, password entry and protection settings')
    parser.add_argument('--pending-rows', action='store_true', help='Compare pending-row rendering and reediting with the identical fixture')
    parser.add_argument('--grid-selection', action='store_true', help='Compare Select All and row-tail-click CPU with identical grid input')
    parser.add_argument('--cell-editor', action='store_true', help='Compare selected-cell editing with the identical shared fixture')
    parser.add_argument('--result-search', action='store_true', help='Compare full scans with cancellation checks and result-search panel navigation')
    parser.add_argument('--change-history', action='store_true', help='Compare staged-edit record, undo and redo CPU with identical large values')
    parser.add_argument('--sql-highlight', action='store_true', help='Compare SQL highlighting, retained job storage and large editor layout')
    parser.add_argument('--matrix', action='store_true', help='Include Matrix inspection and streamed-edit workloads (Unix; base must support shared-tab edits)')
    parser.add_argument('--query-editor', action='store_true', help='Compare query footer and multiple-result tabs with the same fixture')
    parser.add_argument('--redis', action='store_true', help='Compare the same Redis grid fixture on both revisions')
    parser.add_argument('--redis-connections', action='store_true', help='Include the shared Redis connection profile workload')
    parser.add_argument('--redis-pages', action='store_true', help='Include Search, Analyze and Pub/Sub page workloads')
    parser.add_argument('--redis-editor', action='store_true', help='Include Redis command editor idle/edit workloads')
    parser.add_argument('--redis-completion', action='store_true', help='Compare focused command completion frames using the identical fixture')
    parser.add_argument('--redis-editing', action='store_true', help='Include identical single-entry creation workload')
    parser.add_argument('--redis-vectors', action='store_true', help='Compare vector result controls and exercise new input workloads')
    parser.add_argument('--redis-tools', action='store_true', help='Include shared Redis diagnostics and topology workloads')
    parser.add_argument('--postgres-connections', action='store_true', help='Compare only the PostgreSQL connection form at two sizes')
    parser.add_argument('--connection-activity', action='store_true', help='Compare only idle and busy connection toolbar CPU rendering')
    parser.add_argument('--matrix-connector', action='store_true', help='Compare the MCP setup dialog including copy feedback and idle resume')
    parser.add_argument('--redis-tls', action='store_true', help='Compare existing standalone, Cluster, Sentinel and expanded Redis security forms')
    parser.add_argument('--base', required=True, help='Git revision to compare against')
    parser.add_argument('--output', default='target/ui-performance')
    parser.add_argument('--runs', type=int, default=5)
    args = parser.parse_args()
    global BENCHMARKS
    if args.csv_preview:
        BENCHMARKS += ('csv_preview_frame_benchmark',)
        EXPECTED.update(f'csv/preview/{width}/{count}' for width in (500, 1100) for count in (4, 256))
    if args.native_clicks:
        BENCHMARKS = ('shared_click_frame_benchmark',)
        EXPECTED.clear()
        EXPECTED.update(('click/editor', 'click/connections'))
    if args.query_protection:
        BENCHMARKS = ('protection_interaction_frame_benchmark',)
        EXPECTED.clear()
        EXPECTED.update(f'protection/{view}' for view in ('settings', 'menu', 'password', 'password_large'))
    if args.redis_tls:
        BENCHMARKS = ('redis_connection_profile_frame_benchmark', 'redis_sentinel_profile_frame_benchmark', 'redis_cluster_profile_frame_benchmark', 'redis_security_profile_frame_benchmark')
        EXPECTED.clear()
        EXPECTED.add('redis/connection-profile')
        EXPECTED.update(f'redis/sentinel-profile/{count}-seeds-scroll' for count in (1, 8))
        EXPECTED.update(f'redis/cluster-profile/{count}-alternates-scroll' for count in (0, 7))
        EXPECTED.update(f'redis/security-profile/{w}x{h}' for w, h in ((1000, 760), (1400, 1080)))
    if args.matrix_connector:
        BENCHMARKS = ('matrix_connector_frame_benchmark',)
        EXPECTED.clear()
        EXPECTED.update(f'matrix/connector/{w}' for w in (500, 760))
    if args.connection_activity:
        BENCHMARKS = ('connection_activity_frame_benchmark', 'transaction_toolbar_frame_benchmark')
        EXPECTED.clear()
        EXPECTED.update(f'connection/activity/{w}/{d}/{b}' for w in (760, 1280) for d in ('true', 'false') for b in ('true', 'false'))
        EXPECTED.update(f'connection/transaction/{w}/{d}/{b}' for w in (500, 760, 1280) for d in ('true', 'false') for b in ('true', 'false'))
    if args.postgres_connections:
        BENCHMARKS = ('postgres_connection_profile_frame_benchmark', 'postgres_tls_menu_frame_benchmark')
        EXPECTED.clear()
        EXPECTED.update(('postgres/connection-profile/1100x760', 'postgres/connection-profile/780x600', 'postgres/tls-menu/1100x760', 'postgres/tls-menu/780x600'))
    if args.pending_rows:
        BENCHMARKS += ('pending_rows_frame_benchmark',)
        EXPECTED.update(f'grid/pending/{mode}' for mode in ('idle', 'editing'))
    if args.grid_selection:
        BENCHMARKS += ('grid_selection_frame_benchmark',)
        EXPECTED.update(('grid/selection/select-all', 'grid/selection/row-tail-click'))
    if args.cell_editor:
        BENCHMARKS += ('selected_cell_edit_frame_benchmark', 'cell_entry_frame_benchmark')
        EXPECTED.update(('grid/selected-cell-edit/false', 'grid/selected-cell-edit/true', 'grid/cell-entry'))
    if args.result_search:
        BENCHMARKS += ('result_search_cpu_benchmark',)
        EXPECTED.update(('search/scan/text', 'search/scan/numeric', 'search/scan/large-cell', 'search/panel-navigation'))
    if args.change_history:
        BENCHMARKS += ('change_history_action_benchmark',)
        EXPECTED.update(('history/record', 'history/undo', 'history/redo'))
    if args.sql_highlight:
        BENCHMARKS += ('sql_highlight_frame_benchmark',)
        EXPECTED.update(f'sql/highlight/{name}' for name in ('query', 'whitespace'))
        EXPECTED.update(f'sql/layout/{name}/{editing}' for name in ('query', 'whitespace') for editing in ('false', 'true', 'resize'))
    if args.query_editor:
        BENCHMARKS += ('query_editor_results_frame_benchmark',)
        EXPECTED.add('query/editor-history')
        EXPECTED.update(f'query/editor-results/{count}/{width}' for count, width in ((0,1280),(4,1280),(128,760),(4,500)))
    if args.matrix:
        BENCHMARKS += ('matrix_frame_benchmark', 'matrix_stream_edit_frame_benchmark')
        EXPECTED.update(f'matrix/{case}/{width}' for case in ('inspect', 'stream-edit') for width in (760, 1280))
    if args.redis:
        BENCHMARKS += ('redis_key_grid_frame_benchmark', 'redis_hash_inspector_frame_benchmark', 'redis_string_inspector_frame_benchmark', 'redis_browser_chrome_frame_benchmark')
        EXPECTED.update(('redis/grid', 'redis/hash-inspector', 'redis/string-inspector', 'redis/browser-chrome'))
    if args.redis_pages:
        BENCHMARKS += ('redis_tool_pages_frame_benchmark', 'redis_pubsub_table_frame_benchmark')
        EXPECTED.add('redis/pubsub-messages')
        EXPECTED.update(f'redis/page/{page}' for page in ('search', 'analysis', 'analysis-scroll', 'pubsub', 'workbench-history', 'json-edit'))
    if args.redis_editor:
        BENCHMARKS += ('redis_command_pane_frame_benchmark',)
        EXPECTED.update(f'redis/command-editor/{count}/{editing}' for count in (20, 200) for editing in ('false', 'true'))
    if args.redis_completion:
        BENCHMARKS += ('redis_completion_frame_benchmark',)
        EXPECTED.update(f'redis/completion/{case}' for case in ('commands', 'arguments', 'after-idle', 'counted-keys', 'capability', 'typing'))
    if args.redis_editing:
        BENCHMARKS += ('redis_creation_frame_benchmark',)
        EXPECTED.add('redis/editing/create-one')
    if args.redis_vectors:
        BENCHMARKS += ('redis_vector_controls_frame_benchmark',)
        EXPECTED.update(f'redis/vector-controls/{case}' for case in ('results', 'typing', 'after-idle'))
    if args.runs < 5:
        parser.error('--runs must be at least 5')
    root = Path(run(['git', 'rev-parse', '--show-toplevel'], Path.cwd(), capture_output=True).stdout.strip())
    if args.redis_connections:
        BENCHMARKS += ('redis_connection_profile_frame_benchmark',)
        EXPECTED.add('redis/connection-profile')
    if args.redis_tools:
        BENCHMARKS += ('redis_diagnostics_frame_benchmark', 'redis_topology_frame_benchmark')
        EXPECTED.update(('redis/diagnostics', 'redis/topology'))
    if args.structure:
        BENCHMARKS = ('structure_content_width_frame_benchmark',)
        EXPECTED.clear()
        EXPECTED.update(f'structure/{width}/{count}/{phase}' for width in (760, 1280)
                        for count in (5, 512) for phase in ('idle', 'scroll', 'search', 'typing'))
    base_sha = run(['git', 'rev-parse', '--verify', args.base + '^{commit}'], root, capture_output=True).stdout.strip()
    head_sha = run(['git', 'rev-parse', 'HEAD'], root, capture_output=True).stdout.strip()
    logs = (root / args.output).resolve()
    if logs.exists() and any(logs.iterdir()):
        parser.error('output directory must be empty (preserve previous results)')
    logs.mkdir(parents=True, exist_ok=True)
    metadata = dict(base_commit=base_sha, head_commit=head_sha,
                    working_tree=run(['git', 'status', '--porcelain'], root, capture_output=True).stdout,
                    platform=platform.platform(), machine=platform.machine(),
                    cpu=(run(['sysctl', '-n', 'machdep.cpu.brand_string'], root, capture_output=True).stdout.strip()
                         if platform.system() == 'Darwin' else platform.processor()),
                    rustc=run(['mise', 'exec', '--', 'rustc', '-Vv'], root, capture_output=True).stdout,
                    started_utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                    build_profile='release', runs=args.runs, p95_threshold_percent=10,
                    scope='CPU workloads (rendering and optional action/provider benchmarks); excludes event loop, GPU and presentation')
    (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
    base_runs, head_runs = [], []
    with tempfile.TemporaryDirectory(prefix='rustable-ui-base-') as temp:
        base_path = Path(temp) / 'base'
        run(['git', 'worktree', 'add', '--detach', str(base_path), base_sha], root)
        try:
            if args.structure:
                fixture = root / 'src' / 'structure_ui_tests.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'app.rs'
                if 'mod structure_ui_tests;' not in source.read_text():
                    with source.open('a') as output:
                        output.write('\n#[cfg(test)] #[path = "structure_ui_tests.rs"] mod structure_ui_tests;\n')
                metadata['structure_fixture'] = fixture.read_text()
                metadata['structure_baseline_adapter'] = 'Identical portable fixture; actual Structure renderer, same columns, viewports, scroll and search input. No measured-path instrumentation or API adaptation.'
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.csv_preview:
                fixture = root / 'src' / 'csv_preview_ui_tests.rs'
                fixture_text = fixture.read_text()
                # Both versions render the same SQLite fixture and input sequence.
                # Older revisions infer import capability from the engine name.
                if 'struct ConnectorCapabilities' not in (base_path / 'src' / 'db.rs').read_text():
                    fixture_text = fixture_text.replace('            app.capabilities.csv_import = true;\n', '')
                # Geometry assertions are outside the timed interval and rely on
                # candidate-only instrumentation, not on a baseline API.
                fixture_text = re.sub(r'                // BEGIN candidate geometry checks.*?                // END candidate geometry checks\n', '', fixture_text, flags=re.S)
                (base_path / 'src' / fixture.name).write_text(fixture_text)
                source = base_path / 'src' / 'app.rs'
                with source.open('a') as output:
                    output.write('\n#[cfg(test)] #[path = "csv_preview_ui_tests.rs"] mod csv_preview_ui_tests;\n')
                metadata['csv_preview_fixture'] = fixture.read_text()
                metadata['csv_preview_baseline_adapter'] = 'Same SQLite data and input workload. Baseline infers capability from engine; new modal bounds assertions excluded outside timing because baseline has no instrumentation.'
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.native_clicks:
                fixture = root / 'src' / 'click_benchmark.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'connections.rs'
                text = source.read_text()
                if 'include!("click_benchmark.rs");' not in text:
                    source.write_text(text.replace('include!("redis_connection_benchmark.rs");', 'include!("redis_connection_benchmark.rs");\n    include!("click_benchmark.rs");', 1))
                metadata['native_click_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.connection_activity:
                fixture = root / 'src' / 'connection_activity_benchmark.rs'
                fixture_text = fixture.read_text()
                if 'struct ConnectorCapabilities' not in (base_path / 'src' / 'db.rs').read_text():
                    fixture_text = '\n'.join(
                        line for line in fixture_text.split('\n')
                        if not re.fullmatch(r'\s*app\.capabilities = crate::db::ConnectorCapabilities::(?:SQLITE|POSTGRES);', line)
                    )
                    metadata['connection_activity_capability_adapter'] = 'Baseline infers capabilities from engine; candidate supplies the equivalent explicit SQLite/PostgreSQL snapshot. Same actions and fixtures.'
                (base_path / 'src' / fixture.name).write_text(fixture_text)
                source = base_path / 'src' / 'app.rs'
                text = source.read_text()
                if 'include!("connection_activity_benchmark.rs");' not in text:
                    source.write_text(text.replace('mod interaction_tests {', 'mod interaction_tests {\n    include!("connection_activity_benchmark.rs");', 1))
                metadata['connection_activity_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.pending_rows:
                fixture = root / 'src' / 'insert_row_benchmark.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'inserts.rs'
                text = source.read_text()
                if 'include!("insert_row_benchmark.rs");' not in text:
                    source.write_text(text.replace('mod tests {', 'mod tests {\n    include!("insert_row_benchmark.rs");', 1))
                metadata['pending_rows_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.grid_selection:
                fixture = root / 'src' / 'grid_selection_benchmark.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'app.rs'
                text = source.read_text()
                if 'include!("grid_selection_benchmark.rs");' not in text:
                    source.write_text(text.replace('mod interaction_tests {', 'mod interaction_tests {\n    include!("grid_selection_benchmark.rs");', 1))
                metadata['grid_selection_fixture'] = fixture.read_text()
                metadata['grid_selection_scope'] = 'Identical click/Select All/row-tail-click inputs; baseline retains selection on blank clicks. 500 rows, 3 columns, 1200x800, 20 warmups/160 samples, synthetic idle jump. CPU layout+tessellation, not presentation.'
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.cell_editor:
                fixture = root / 'src' / 'cell_edit_contrast_tests.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'app.rs'
                text = source.read_text()
                if 'include!("cell_edit_contrast_tests.rs");' not in text:
                    text = text.replace('mod interaction_tests {', 'mod interaction_tests {\n    include!("cell_edit_contrast_tests.rs");', 1)
                    source.write_text(text)
                metadata['cell_editor_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.result_search:
                fixture = root / 'src' / 'result_search_performance.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'result_search.rs'
                original = source.read_text()
                with source.open('a') as output:
                    if 'mod performance;' not in original:
                        output.write('\n#[cfg(test)] #[path = "result_search_performance.rs"] mod performance;\n')
                    if 'fn scan_until_cancelled(' not in original:
                        # Baseline has no mid-scan cancellation. The shared full-scan
                        # fixture never cancels: this adapter calls its unchanged scan.
                        output.write('\n#[cfg(test)] fn scan_until_cancelled(grid: &Arc<Grid>, needle: String, case: bool, mut cancelled: impl FnMut() -> bool) -> Option<Found> { if cancelled() { None } else { Some(scan(grid, needle, case)) } }\n')
                        output.write('\n#[cfg(test)] use std::sync::atomic::{AtomicBool, Ordering};\n')
                metadata['result_search_fixture'] = fixture.read_text()
                metadata['result_search_baseline_adapter'] = 'Uncancelled shared workloads call the unchanged baseline scan; candidate checks cancellation between cells.'
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.postgres_connections:
                fixture = root / 'src' / 'postgres_connection_benchmark.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'connections.rs'
                text = source.read_text()
                if 'include!("postgres_connection_benchmark.rs");' not in text:
                    source.write_text(text.replace('include!("redis_connection_benchmark.rs");', 'include!("redis_connection_benchmark.rs");\n    include!("postgres_connection_benchmark.rs");'))
                metadata['postgres_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.change_history:
                fixture = root / 'src' / 'change_history_performance.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'change_history.rs'
                if 'mod performance;' not in source.read_text():
                    with source.open('a') as output:
                        output.write('\n#[cfg(test)] #[path = "change_history_performance.rs"] mod performance;\n')
                metadata['change_history_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.sql_highlight:
                fixture = root / 'src' / 'sql_highlight_performance.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'sql_highlight.rs'
                if 'mod performance;' not in source.read_text():
                    with source.open('a') as output:
                        output.write('\n#[cfg(test)] #[path = "sql_highlight_performance.rs"] mod performance;\n')
                metadata['sql_highlight_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.query_editor:
                fixture = root / 'src' / 'query_layout_qa.rs'
                fixture_text = fixture.read_text()
                base_fixture_text = fixture_text
                if 'struct ConnectorCapabilities' not in (base_path / 'src' / 'db.rs').read_text():
                    # Older code inferred SQLite editing directly from engine.
                    # Candidate needs the equivalent explicit connected snapshot.
                    base_fixture_text = '\n'.join(
                        line for line in fixture_text.split('\n')
                        if 'app.capabilities = crate::db::ConnectorCapabilities::SQLITE;' not in line
                    )
                    metadata['query_editor_capability_adapter'] = 'Baseline infers SQLite capabilities from engine; candidate fixture sets the equivalent explicit SQLite capability snapshot. Same engine, data, actions and viewport.'
                (base_path / 'src' / fixture.name).write_text(base_fixture_text)
                app = base_path / 'src' / 'app.rs'
                if 'mod query_layout_qa;' not in app.read_text():
                    with app.open('a') as output:
                        output.write('\n#[cfg(test)] #[path = "query_layout_qa.rs"] mod query_layout_qa;\n')
                metadata['query_editor_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.redis_pages:
                fixture = root / 'src' / 'redis_pubsub_benchmark.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                source = base_path / 'src' / 'redis_pubsub_view.rs'
                if 'include!("redis_pubsub_benchmark.rs")' not in source.read_text():
                    with source.open('a') as output:
                        output.write('\n#[cfg(test)] include!("redis_pubsub_benchmark.rs");\n')
                metadata['pubsub_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.redis_vectors:
                fixture = root / 'src' / 'redis_vector_benchmark.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                library = base_path / 'src' / 'lib.rs'
                if 'mod redis_vector_benchmark;' not in library.read_text():
                    with library.open('a') as output:
                        output.write('\n#[cfg(all(test, not(target_arch = "wasm32")))] mod redis_vector_benchmark;\n')
                vector_source = base_path / 'src' / 'redis_vector_search.rs'
                if not vector_source.exists():
                    source = (root / 'src' / 'redis_vector_search.rs').read_text().replace('BENCHMARK_HAS_CONTROLS: bool = true', 'BENCHMARK_HAS_CONTROLS: bool = false')
                    vector_source.write_text(source)
                    with library.open('a') as output:
                        output.write('\n#[cfg(test)] mod redis_vector_search;\n')
                metadata['vector_baseline_adapter'] = 'Results: identical 20 rows, baseline Refresh versus candidate controls. New typing/after-idle: identical current form transplanted into base, measuring the new workload against base rendering dependencies, not a pre-existing feature. Absolute timings retained; no claim of before/after feature equivalence for new interactions.'
                metadata['vector_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.redis or args.redis_editor or args.redis_pages or args.redis_completion or args.redis_editing:
                # New workload, identical source on each side; never change the
                # workload in just the candidate and call it a comparison.
                fixture = root / 'src' / 'redis_browser_benchmark.rs'
                shutil.copy2(fixture, base_path / 'src' / fixture.name)
                workspace = base_path / 'src' / 'redis_workspace.rs'
                source = workspace.read_text()
                if 'include!("redis_browser_benchmark.rs")' not in source:
                    workspace.write_text(source + '\ninclude!("redis_browser_benchmark.rs");\n')
                if 'fn prepare_analysis_benchmark(' not in source:
                    with workspace.open('a') as output:
                        output.write('\n#[cfg(test)] impl Workspace { fn prepare_analysis_benchmark(&mut self) {} }\n')
                    metadata['analysis_baseline_adapter'] = 'Same 1,000 names and memory values; candidate adds full report metadata and expiry/type tables.'
                if 'fn prepare_results_benchmark(' not in source:
                    with workspace.open('a') as output:
                        output.write('\n#[cfg(test)] impl Workspace { fn prepare_results_benchmark(&mut self, values: Vec<redis::Value>) { self.output = render_values(&values); } }\n')
                    metadata['results_baseline_adapter'] = 'Identical 100 reply values; baseline renders combined text, candidate renders individual command results. Preparation excluded from frame timings.'
                editor = base_path / 'src' / 'redis_command_editor.rs'
                if 'fn show_capability_benchmark(' not in editor.read_text():
                    with editor.open('a') as output:
                        output.write('\n#[cfg(test)] impl Editor { pub(crate) fn show_capability_benchmark(&mut self, ui: &mut egui::Ui, text: &mut String, enabled: bool) -> Option<String> { self.show(ui, text, enabled) } }\n')
                    metadata['capability_baseline_adapter'] = 'Same focused command text; baseline shows ordinary completion, candidate adds advisory cached-version warning.'
                metadata['redis_fixture'] = fixture.read_text()
                (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            if args.redis or args.redis_editor or args.redis_pages or args.redis_completion or args.redis_editing:
                # All shared fixture variants compile the page workload, even
                # when another Redis workload is selected for measurement.
                # The current catalog benchmark represents already loaded data,
                # never an attempted request to the disconnected fixture worker.
                # Older catalogs contain names only and need no metadata cache.
                search = base_path / 'src' / 'redis_search.rs'
                source = search.read_text()
                if 'fn prepare_catalog_benchmark(' not in source:
                    source = source.replace('impl View {', 'impl View {\n    #[cfg(test)]\n    pub(crate) fn prepare_catalog_benchmark(&mut self) { self.catalog_loaded = true; }', 1)
                    search.write_text(source)
                    metadata['search_catalog_baseline_adapter'] = 'Mark names-only catalog loaded; candidate adds cached metadata. No network in either measurement.'
                    (logs / 'environment.json').write_text(json.dumps(metadata, indent=2))
            # Both builds finish before any timing. Separate saved executables
            # prevent the second build from replacing the first benchmark binary.
            # Vendored crates can share Cargo package IDs across worktrees.
            # Never let baseline artifacts satisfy candidate dependencies.
            target = root / 'target' / 'ui-performance-build'
            base_binary = build(base_path, target / 'base', logs, 'base')
            head_binary = build(root, target / 'head', logs, 'head')
            for index in range(args.runs):
                order = ('base', 'head') if index % 2 == 0 else ('head', 'base')
                for label in order:
                    print(f'UI benchmark pair {index + 1}/{args.runs}: {label}', flush=True)
                    rows = measure(base_binary if label == 'base' else head_binary,
                                   base_path if label == 'base' else root, logs, label, index)
                    (base_runs if label == 'base' else head_runs).append(rows)
            if args.redis_tls:
                absolute = []
                for index in range(args.runs):
                    result = run([str(head_binary), 'redis_forwarded_tls_frame_benchmark', '--ignored', '--nocapture', '--test-threads=1'], root, capture_output=True)
                    output = result.stdout + result.stderr
                    (logs / f'head-forwarded-tls-{index}.log').write_text(output)
                    parsed = parse_output(output)
                    if set(parsed) != {'redis/forwarded-tls/1-mappings', 'redis/forwarded-tls/16-mappings'}:
                        raise ValueError('missing forwarded TLS workloads')
                    absolute.append(parsed)
                (logs / 'forwarded-tls-new-workload.json').write_text(json.dumps(dict(scope='Candidate-only unverified TLS and local-forward scrolling/after-idle workloads; no equivalent baseline controls', runs=absolute), indent=2))
            if args.redis_editing:
                # This interaction did not exist in the base. Record absolute
                # release costs, not a misleading comparison with one old row.
                absolute = []
                for index in range(args.runs):
                    result = run([str(head_binary), 'redis_creation_many_frame_benchmark', '--ignored', '--nocapture', '--test-threads=1'], root, capture_output=True)
                    output = result.stdout + result.stderr
                    (logs / f'head-create-100-{index}.log').write_text(output)
                    parsed = parse_output(output)
                    if set(parsed) != {'redis/editing/create-100-scroll'}:
                        raise ValueError('missing 100-entry editing workload')
                    absolute.append(parsed)
                (logs / 'editing-new-workload.json').write_text(json.dumps(dict(scope='Candidate-only 100-entry scrolling/after-idle workload; no pre-existing feature comparison', runs=absolute), indent=2))
            if args.pending_rows:
                absolute = []
                for index in range(args.runs):
                    result = run([str(head_binary), 'pending_row_reopen_frame_benchmark', '--ignored', '--nocapture', '--test-threads=1'], root, capture_output=True)
                    output = result.stdout + result.stderr
                    (logs / f'head-pending-reopen-{index}.log').write_text(output)
                    parsed = parse_output(output)
                    if set(parsed) != {'grid/pending/reopen'}:
                        raise ValueError('missing pending-row reediting workload')
                    absolute.append(parsed)
                (logs / 'pending-reopen-new-workload.json').write_text(json.dumps(dict(scope='Candidate-only pending-row double-click reopening; baseline cannot complete this interaction', runs=absolute), indent=2))
            if args.pending_rows:
                absolute = []
                for index in range(args.runs):
                    result = run([str(head_binary), 'pending_row_navigation_frame_benchmark', '--ignored', '--nocapture', '--test-threads=1'], root, capture_output=True)
                    output = result.stdout + result.stderr
                    (logs / f'head-pending-navigation-{index}.log').write_text(output)
                    parsed = parse_output(output)
                    if set(parsed) != {'grid/pending/navigation'}:
                        raise ValueError('missing pending-row keyboard workload')
                    absolute.append(parsed)
                (logs / 'pending-navigation-new-workload.json').write_text(json.dumps(dict(scope='Candidate-only pending-row arrows, Enter, Escape and first navigation after idle; baseline cannot complete this interaction', runs=absolute), indent=2))
            comparisons = compare(base_runs, head_runs)
            report = dict(environment=metadata, base_runs=base_runs, head_runs=head_runs, comparisons=comparisons)
            (logs / 'results.json').write_text(json.dumps(report, indent=2))
            lines = ['# UI CPU performance comparison', '', metadata['scope'], '',
                     '| Scenario | Base p95 ms | Candidate p95 ms | Change | Result |',
                     '| --- | ---: | ---: | ---: | --- |']
            for row in comparisons:
                lines.append(f"| {row['name']} | {row['base_p95_ms']:.4f} | {row['head_p95_ms']:.4f} | {row['change_percent']:+.1f}% | {row['status']} |")
            summary = '\n'.join(lines) + '\n'
            (logs / 'summary.md').write_text(summary)
            print(summary)
            if os.environ.get('GITHUB_STEP_SUMMARY'):
                with open(os.environ['GITHUB_STEP_SUMMARY'], 'a') as output:
                    output.write(summary)
            return 1 if any(r['status'] == 'regression' for r in comparisons) else 2 if any(r['status'] == 'inconclusive' for r in comparisons) else 0
        finally:
            run(['git', 'worktree', 'remove', '--force', str(base_path)], root)
            # Raw measurements and logs stay; bulky binaries are not CI artifacts.
            for label in ('base', 'head'):
                (logs / (label + ('-tests.exe' if os.name == 'nt' else '-tests'))).unlink(missing_ok=True)


if __name__ == '__main__':
    raise SystemExit(main())
