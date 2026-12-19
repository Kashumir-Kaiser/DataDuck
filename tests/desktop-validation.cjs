const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

function launcher(invoke) {
  const elements = new Map();
  function element(id) {
    if (!elements.has(id)) elements.set(id, { setAttribute() {}, focus() {}, scrollIntoView() {} });
    return elements.get(id);
  }
  const app = fs.readFileSync(path.join(__dirname, '../desktop/ui/app.js'), 'utf8');
  vm.runInNewContext(app, {
    document: { getElementById: element }, window: { __TAURI__: { core: { invoke } } },
    setTimeout, clearTimeout
  });
  return element;
}

test('a stalled output check coalesces edits and discards obsolete results', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });

  const checks = [];
  function invoke(command, args) {
    if (command === 'choose') return { count: 1, automatic: 'sales.html', preview: ['sales.csv'] };
    if (command === 'reset') return { count: 0, automatic: '', preview: [] };
    assert.equal(command, 'validate');
    return new Promise((resolve, reject) => checks.push({ name: args.name, resolve, reject }));
  }
  const element = launcher(invoke);
  const settle = () => new Promise(resolve => setImmediate(resolve));
  function edit(name) {
    element('name').oninput({ target: { value: name } });
    t.mock.timers.tick(151);
  }

  const choosing = element('choose').onclick();
  await settle();
  for (let i = 1; i <= 30; ++i) edit('sales-' + i);
  assert.deepEqual(checks.map(c => c.name), ['']);
  assert.equal(element('create').disabled, true);

  checks[0].reject('obsolete error');
  await settle();
  assert.deepEqual(checks.map(c => c.name), ['', 'sales-30']);
  assert.equal(element('nameError').textContent, '');
  assert.equal(element('create').disabled, true);
  checks[1].resolve();
  await choosing;
  assert.equal(element('create').disabled, false);

  edit('another');
  edit('queued');
  await element('clear').onclick();
  checks[2].resolve();
  await settle();
  assert.equal(checks.length, 3);
  assert.equal(element('create').disabled, true);
});

const summary = {
  rows: 14, cleaned: 11, duplicates: 2, empty: 1, nulls: 7, invalid: 4, trimmed: 3,
  ambiguous: 1, tables: 2, xlsx_error: null
};

async function createReport(exportAction, unavailable = null) {
  const result = {
    name: 'Sales.html', project_name: 'SalesBI', clean_name: 'Sales-cleaned', unavailable,
    rows: 14, rejected_rows: 2, skipped: 1, partial: true, project: null, cleaning: null, saved: null
  };
  const element = launcher((command, args) => {
    if (command === 'choose') return { count: 1, automatic: result.name, preview: ['Sales.xlsx'] };
    if (command === 'validate') return;
    if (command === 'create') return result;
    if (command === 'reset') return { count: 0, automatic: '', preview: [] };
    return exportAction(command, args, result);
  });
  await element('choose').onclick();
  await element('form').onsubmit({ preventDefault() {} });
  return element;
}

test('preview and downloads preserve both names and remain available after Power BI', async () => {
  const calls = [];
  const el = await createReport((command, args, result) => {
    calls.push([command, { ...args }]);
    if (command === 'clean') result.cleaning = summary;
    if (command === 'save_clean') {
      if (args.name === 'existing') throw new Error('Already exists');
      result.clean_name = args.name;
      result.saved = 'C:/Data/' + args.name + (args.format === 'xlsx' ? '.xlsx' : '');
    }
    if (command === 'project') result.project = args.name + '.pbip';
    return { ...result };
  });
  el('projectName').value = 'Monthly';
  await el('clean').onclick();
  assert.equal(el('result').hidden, true);
  assert.equal(el('cleanPreview').hidden, false);
  assert.match(el('cleanSummary').textContent, /11 of 14 rows kept/);
  assert.match(el('omissions').textContent, /2 rejected rows · 1 skipped source/);
  for (const key of ['duplicates','empty','nulls','invalid','trimmed','ambiguous']) {
    assert.equal(el(key).textContent, String(summary[key]));
  }
  assert.equal(el('cleanName').value, 'Sales-cleaned');
  assert.equal(el('saved').hidden, true);
  el('cleanName').value = 'existing';
  await el('csv').onclick();
  assert.match(el('error').textContent, /Already exists/);
  assert.equal(el('cleanPreview').hidden, false);
  assert.equal(el('csv').disabled, false);
  el('cleanName').value = 'clean';
  await el('back').onclick();
  assert.equal(el('projectName').value, 'Monthly');
  await el('createProject').onclick();
  assert.equal(el('createProject').hidden, true);
  assert.equal(el('openProject').hidden, false);
  assert.equal(el('clean').disabled, false);
  await el('clean').onclick();
  assert.equal(el('cleanName').value, 'clean');
  await el('xlsx').onclick();
  assert.equal(el('savedPath').textContent, 'Saved C:/Data/clean.xlsx');
  await el('csv').onclick();
  assert.equal(el('savedPath').textContent, 'Saved C:/Data/clean');
  assert.equal(el('saved').hidden, false);
  await el('showClean').onclick();
  assert.deepEqual(calls, [
    ['clean', {}], ['save_clean', {format:'csv', name:'existing'}], ['project', {name:'Monthly'}],
    ['save_clean', {format:'xlsx', name:'clean'}], ['save_clean', {format:'csv', name:'clean'}],
    ['open', {target:'cleanFolder'}]
  ]);
  await el('back').onclick();
  await el('newReport').onclick();
  assert.equal(el('form').hidden, false);
  assert.equal(el('result').hidden, true);
  assert.equal(el('cleanPreview').hidden, true);
});

test('cleaning can be cancelled, then retried with CSV despite project and workbook limits', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let cancel;
  const el = await createReport((command, args, result) => {
    if (command === 'phase') return { phase:'Cleaning', counts:[1,2] };
    if (command === 'cancel') return cancel('Cancelled');
    if (!cancel) return new Promise((_, reject) => { cancel = reject; });
    return { ...result, cleaning: { ...summary, xlsx_error: 'Choose CSV.' } };
  }, 'Power BI limit');
  assert.equal(el('createProject').disabled, true);
  assert.equal(el('clean').disabled, false);
  const job = el('clean').onclick();
  t.mock.timers.tick(250);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(el('progress').textContent, 'Cleaning table 1 of 2');
  assert.equal(el('busy').hidden, false);
  assert.equal(el('newReport').disabled, true);
  await el('cancel').onclick();
  await job;
  assert.equal(el('error').textContent, 'Cancelled');
  assert.equal(el('busy').hidden, true);
  assert.equal(el('clean').disabled, false);
  await el('clean').onclick();
  assert.equal(el('error').textContent, '');
  assert.equal(el('xlsx').disabled, true);
  assert.equal(el('xlsxError').textContent, 'Choose CSV.');
  assert.equal(el('csv').disabled, false);
});
