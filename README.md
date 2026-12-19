# DataDuck

Turn local Excel workbooks and delimited files into a single interactive HTML dashboard. DataDuck reads the files locally, groups tables with matching columns, and computes exact counts using SSD scratch space. The report embeds its JavaScript, CSS, chart library, and data. You can move the HTML to another computer and open it without the inputs or a network connection.

## Run on Windows

Download [DataDuck v0.3.0 for Windows x64](https://github.com/Kashumir-Kaiser/DataDuck/releases/download/v0.3.0/dataduck.exe) and double-click `dataduck.exe` to open the launcher. The [SHA-256 checksum](https://github.com/Kashumir-Kaiser/DataDuck/releases/download/v0.3.0/dataduck.exe.sha256) is available separately. Choose one or more XLSX, CSV, or TSV files, set the dashboard name and folder, then select **Create dashboard**. **Open dashboard** opens the published HTML in your default browser. The launcher uses the installed [Evergreen WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/).

After **Create dashboard**, use **Clean data** to save a cleaned copy or **Create Power BI project** to build an editable report. You can do both in either order, even if the original files have moved. A dashboard named `Prices.html` defaults to `PricesBI/PricesBI.pbip` for Power BI. If a cell exceeds Power BI’s text limit, DataDuck finishes the HTML, identifies the source, row and field, and keeps cleaned downloads available.

DataDuck keeps temporary rows on this computer until you choose **New report** or close the launcher. Both actions release the temporary data and leave your saved files intact.

### Save a cleaned copy

Choose **Clean data** beside the Power BI button. The preview shows how many accepted rows will remain, counts changes, and flags ambiguous values for review. Rejected rows and skipped sources appear separately for partial reports. The original files, dashboard and Power BI project stay unchanged.

- DataDuck trims surrounding whitespace and clears whole-cell `NULL` in any letter case. Missing cells, Excel errors and formulas without cached values become blanks. Literal text such as `NA`, `N/A` and `#N/A` is preserved. Cell counts cover the accepted input before deduplication.
- Rows that become entirely blank are removed. Partially populated rows stay. For each table the first row with a given set of cleaned values wins, even across files or sheets with reordered columns. Case, internal spaces and leading zeros still distinguish values. Check the duplicate count if identical records represent separate transactions.
- **Download Excel (.xlsx)** saves `Prices-cleaned.xlsx` with one worksheet per table. Import the file into Google Sheets or open it in Excel. Headers, formula-like text, padded IDs and numbers beyond Excel's precision are stored as text. DataDuck offers CSV if the data exceeds [Excel worksheet limits](https://support.microsoft.com/en-us/excel/excel-specifications-and-limits) or the [Google Sheets import limits](https://support.google.com/drive/answer/37603?hl=en) of 20 million cells or 100 MB.
- **Download CSV** saves UTF-8 data without a BOM. A single table produces `Prices-cleaned.csv`. Multiple tables produce a `Prices-cleaned` folder with `table-0001.csv`, `table-0002.csv` and so on. CSV preserves formula-like text for scripts. Use XLSX when opening untrusted data in a spreadsheet because spreadsheet programs may execute CSV formulas.

Enter a base name without an extension. Downloads are saved beside the dashboard and never overwrite an existing file or folder. **Show cleaned file in folder** opens the destination. Use **Back to report** to return to Power BI. Cleanup runs locally and uses disk-backed sorting only when requested.

### Run from a terminal

Run `.\dataduck.exe prompt` for the terminal in the executable’s folder. The prompt displays `.\DataDuck `. Type a command and its arguments, quoting paths that contain spaces.

```text
build "Sales data.xlsx" -o "Sales report.html"
inspect "Sales data.xlsx" --sheet "Monthly sales" --rows 20
```

Type `help` to see the commands or `exit` to close the prompt. You can run several commands in the same session.

You can also run the executable directly from a terminal. Commands with arguments use your current working directory. A downloaded Google Sheets workbook can be used directly as an XLSX. CSV and TSV exports represent individual sheets.

```powershell
.\dataduck.exe build .\sales.xlsx -o .\sales.html
.\dataduck.exe build .\january.csv .\february.xlsx -o .\report.html
.\dataduck.exe build .\downloads --recursive -o .\report.html --overwrite
.\dataduck.exe inspect .\sales.xlsx --sheet "Transactions" --rows 20
```

Open the resulting HTML in a browser. The table and column selectors show statistics over all accepted rows. Hover or drag across a chart to examine its buckets. The preview searches up to 100 sampled rows per table. Each sampled record includes a source and row number.

For optional CLI exports, choose fresh destinations. Each logical table gets a CSV named in the report. `--clean-dir` exports the report's accepted rows using the configured source rules. It preserves duplicates and literal `NULL` by default. The NDJSON log contains source coordinates, actions, and bounded excerpts. Source data can appear in the dashboard sample, top values, and diagnostics.

```powershell
.\dataduck.exe build .\downloads --config .\recipe.toml -o .\report.html --clean-dir .\cleaned --issues .\issues.ndjson
```

## Export an editable Power BI project

In the DataDuck prompt, run either of these commands with a fresh output directory:

```text
powerbi export "Automobile-Dataset.xlsx" -o PricesBI
powerbi export ".\inputs" --recursive -o MonthlyBI --charts charts.json --html monthly.html
```

Open `PricesBI\PricesBI.pbip` in 64-bit Power BI Desktop and select **Refresh** to load the cleaned rows. If prompted, enable the Desktop project features used by your Desktop build. Keep the whole project folder together. The import uses local CSV partitions under `DataDuck\snapshots`; the original workbook is only needed for a later DataDuck run. When moving the project, open **Transform data → Edit parameters**, set `DataDuckSnapshotFolder` to the snapshot's full directory path on that computer, and refresh.

Analysis pages use native visuals and explicit measures on the cleaned facts. Selecting a category filters other visuals on the same page. The **Export profile** page shows the whole snapshot, including missing values and skipped sources. DataDuck selects up to four logical tables for analysis pages and up to eight visuals per selected table. The model includes all supported cleaned tables. Each snapshot's `chart-decisions.ndjson` records the original layout decisions, including candidates that missed the page budget.

| Profile evidence | Default visual |
|---|---|
| All missing, constant, identifier, or nearly unique text | Statistics and record detail |
| Boolean or exactly the pair 0 and 1 | Two-category counts |
| Integral four-digit year field | Ordered counts by year value |
| Typed date or datetime | Chronological record counts, according to populated periods |
| Integral field with 2–12 distinct values | Ordered value counts |
| Other numeric field | Histogram with compact labels and exact interval tooltips |
| Text with 2–12 values | Category counts |
| Other repeated text | Top 10 and an exact Other group |

DataDuck recognizes common price fields for averaging. Business comparisons use a dimension and an approved measure in the same table. They require at least 10 records with both values and at least two populated groups. To declare a sum or choose a primary measure or dimension, pass `--charts` with a version-1 JSON file. Source names match the input-relative labels used by the source audit. For example:

```json
{
  "version": 1,
  "tables": [{
    "match": { "source": "Automobile-Dataset.xlsx", "sheet": "automobile_dataset" },
    "fields": {
      "Selling_Price": { "role": "measure", "aggregate": "average", "priority": 100 },
      "Make": { "role": "category", "priority": 100 },
      "Engine_Size": { "role": "numeric", "priority": 90 },
      "Year": { "role": "year" }
    }
  }]
}
```

Field roles are `identifier`, `category`, `year`, `event_date`, `numeric`, `measure`, and `profile_only`. Measures accept `average`, `sum`, `min`, and `max`. Field and table priorities range from 0 through 100. Keep input cleaning and header overrides in the existing `--config` TOML file.

### Refresh a report you edited

```text
powerbi update-data "Automobile-Dataset.xlsx" -o PricesBI
```

Set **DataDuckSnapshotFolder** in Desktop to the directory printed by the command and select **Refresh**. The command publishes a content-addressed snapshot and preserves your PBIR pages and TMDL measures. Repeating an identical update reuses the verified snapshot. To roll back, select a previous snapshot directory. A changed schema requires a fresh export. The original histogram cuts, category membership, and calendar grain stay fixed for saved filters. New numerical extremes get overflow bins, new categories enter Other, and calendar lookups can extend to 512 periods at the original grain.

The Power BI exporter shares DataDuck's Windows memory limit, SSD scratch, and transactional source cleaning. Combined HTML and Power BI exports read the original workbooks once. Power BI Desktop uses its own memory during refresh. Text values above 32,000 UTF-16 units or a generated model above the 16,000 table-plus-column budget produce a diagnostic before publication. Numeric values beyond the supported import precision are preserved as text, with the exact DataDuck profile available.

## How data is interpreted

- Matching normalized header names form one logical table. Reordered columns align automatically. An added or removed column creates another table. The first contributing source supplies the display names and order.
- Empty and whitespace-only cells become missing. Text IDs, duplicates, and literal values such as `NA` are preserved. Whole-column inference includes the last accepted row. A text conflict keeps the original lexemes available. Date and numeric distributions use all valid values.
- Numerical, categorical, and date bucket counts, distinct counts, and top-value rankings are exact. The displayed mean is rounded. Time charts count records by date. Missing-value reasons, row repairs, ignored headers, and skipped sources are visible in the source audit.
- A recoverable malformed record is excluded when the reader can identify its end. If CSV framing or worksheet integrity fails, DataDuck discards that entire source. Other valid files or sheets can still produce a partial report. An unreadable workbook-wide structure can affect every sheet in that workbook.
- Visible worksheets are included by default. A sheet-specific recipe can include a hidden worksheet. Excel formulas use cached values. A missing cached value or spreadsheet error becomes a recorded missing cell. DataDuck reads one rectangular table per source or worksheet.
- An explicit header selection takes precedence over Excel table metadata and automatic header detection. For ambiguous headers, inspect the original row coordinates and supply a recipe. An all-text first row inferred as a header is identified in the audit.

## Configure a messy source

Save a UTF-8 TOML file such as `recipe.toml`. Source path globs match input-relative paths. Matching rules must be mutually exclusive. XLSX coordinates are Excel row numbers. Delimited input uses logical records, so a quoted multiline field still belongs to a single record.

```toml
version = 1

[[source]]
path = "monthly-*.xlsx"
sheet = "Transactions"
header_rows = [4]
data_end_row = 80000
skip_repeated_headers = true

[source.columns."Order ID"]
type = "text"

[source.columns."Order Date"]
date_format = "%d/%m/%Y"

[source.columns."Region"]
null_tokens = ["(missing)"]
```

For two header rows, use `header_rows = [4, 5]`. For a headerless source, use `headerless = true` and optionally `names = ["ID", "Amount"]`. Select a one-based inclusive column range with `column_range = [2, 6]`. Set `data_start_row` or `data_end_row` to exclude preambles and footers. Text input supports a delimiter override such as `delimiter = ";"` and an encoding override such as `encoding = "windows-1252"`. UTF-8, BOM-marked UTF-16LE/BE, and explicit BOM-less UTF-16 are supported.

## Resource limits and outcomes

The Windows CLI installs a **1,000,000,000-byte process commit limit** before ingestion. The desktop launcher applies the same budget to its entire Windows job before creating its WebView2 environment. On the Windows 11 benchmark guest the effective limit was 999,997,440 bytes after page rounding. The launcher checks that the WebView2 processes belong to its job. DataDuck streams sparse rows and stores shared strings, committed segments, and sorted frequency runs on disk. Opening a published dashboard or Power BI project launches the external application outside the DataDuck job. The CLI prints peak scratch and process memory statistics at the end of a successful build. In the DataDuck prompt, each command releases its data buffers and scratch files when it finishes. The reported peak process memory covers the session so far.

CLI scratch defaults to the system temporary directory. The GUI keeps retained sessions in its application folder under local app data. Both use a 24 GiB scratch quota and a 2 GiB free-space reserve. A compressed workbook can need several times its physical size. Use an SSD with enough room.

```powershell
.\dataduck.exe build .\downloads -o .\report.html --temp-dir D:\DataDuckTemp --temp-limit-gib 40
```

The default HTML cap is 32 MiB. The writer drops samples and then diagnostic examples if needed, and records those omissions in the report. When the required exact profiles exceed the limit, use the size in the error message to choose `--max-html-mib`. Field, row, and column limits are 1 MiB, 16 MiB, and 16,384 respectively. The portable formats supported are XLSX, CSV, and TSV.

| Exit code | Meaning |
|---|---|
| 0 | Report completed, or inspection succeeded. |
| 2 | Report published with data omissions. Check the source audit. |
| 1 | Processing failed. The previous dashboard is preserved. |
| 64 | Invalid command line or configuration. |

### Measured Power BI export cost

These Linux release measurements cover DataDuck through snapshot publication. Each median uses three runs on the same input. Desktop refresh runs separately.

| Input | Records | Median PBIP export | Peak resident memory across the three runs |
|---|---:|---:|---:|
| 1.100 GB CSV | 1,000,000 | 8.85 s | 42.5 MB |
| 1.098 GB XLSX with distinct long strings | 258,672 | 16.54 s | 41.0 MB |

The test wrote every accepted row, verified source and profile counts, and checked that the original inputs were ingested once. Additional Linux tests exercised 900 MB delimited inputs spread across 128 files, highly unique and repeated values, a compressed worksheet expanding to 1.10 GB, and an 8,192-column sparse worksheet.

## Build and verify

Use current stable 64-bit Rust. Building requires Cargo and the native toolchain for the target. Running the finished CLI requires only the executable. uPlot 1.6.32 and its MIT license are vendored under `assets/` and included in the report.

```powershell
cargo test --locked
cargo build --locked --release
python scripts/benchmark.py --exe target/release/dataduck.exe --small
```

The Windows x64 desktop artifact uses the MSVC target with the static WebView2 loader and static C runtime. The Windows workflow exercises the executable in a fresh folder and publishes its SHA-256 checksum alongside it.

On a fixed-memory 4 GB Windows machine, install the two test dependencies and run the launcher benchmark with the published v0.2.0 executable as the baseline. The driver launches fresh processes, exercises Explorer and records three interleaved runs per workload, including the kernel job commit peak and simultaneous private working-set samples.

```powershell
python -m pip install pywinauto==0.6.9 psutil==7.1.3
python scripts/windows-desktop/launcher.py --benchmark --exe .\dataduck.exe --baseline .\v0.2.0\dataduck.exe --output launcher-windows.json
```

The benchmark driver generates inputs, measures the release process, and validates report counts against the generated data. Remove `--small` for the full matrix. It covers one large CSV, many files, a large XLSX shared-string table, high compression, wide sparse sheets, missing fields, and high and low cardinality. The Windows and Linux CI workflow builds the executable and runs the smoke matrix.

Use `--case missing --bytes 11945129` to generate 500,000 records with 14 empty fields each. On Linux, compact missing-value codes reduced peak scratch from 94,413,870 bytes at `0e4494a` to 24,413,870 bytes. The generated HTML was byte-for-byte identical across three runs of each release build.

Two Linux release runs illustrate the resource tradeoff. A 1.10 GB CSV with one million records used about 40 MiB peak resident memory and 1.15 GB scratch. A 1.098 GB XLSX with 258,672 distinct long labels used about 39 MiB peak resident memory and 3.04 GB scratch. The Windows desktop release candidate `desktop-rc.2` was benchmarked against the published v0.2.0 CLI on a Windows 11 Pro Hyper-V guest with 4 GiB fixed memory and two virtual CPUs. The table gives three-run medians. Startup ends when the file-picker button is available. The GUI timer starts when the enabled button is invoked. The CLI timer starts at process launch. Both end when a Windows directory-change notification reveals the published output.

| Input | Startup | v0.2.0 HTML | Desktop HTML | Deferred Power BI | HTML change |
|---|---:|---:|---:|---:|---:|
| 1.10 GB CSV | 1.49 s | 50.80 s | 39.72 s | 17.82 s | -21.81% |
| 1.098 GB XLSX | 1.62 s | 32.97 s | 33.20 s | 12.87 s | +0.71% |
| 128 CSV files | 1.35 s | 44.25 s | 35.95 s | 14.80 s | -18.75% |
| Sparse sheet, 8,192 columns | 1.05 s | 0.14 s | 0.17 s | 0.62 s | +21.01% |

Both large inputs met the 10% HTML target. Across the 12 runs, the highest aggregate commit was 175,607,808 bytes. The full results include individual timings, simultaneous private working-set samples, and peak scratch usage. [Download the full benchmark](https://github.com/Kashumir-Kaiser/DataDuck/releases/download/desktop-rc.2/windows11-4gb-benchmark.json)
