const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

test('a stalled output check coalesces edits and discards obsolete results', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const elements = new Map();
  function element(id) {
    if (!elements.has(id)) elements.set(id, { setAttribute() {}, focus() {} });
    return elements.get(id);
  }

  const checks = [];
  function invoke(command, args) {
    if (command === 'choose') return { count: 1, automatic: 'sales.html', preview: ['sales.csv'] };
    if (command === 'reset') return { count: 0, automatic: '', preview: [] };
    assert.equal(command, 'validate');
    return new Promise((resolve, reject) => checks.push({ name: args.name, resolve, reject }));
  }
  const app = fs.readFileSync(path.join(__dirname, '../desktop/ui/app.js'), 'utf8');
  vm.runInNewContext(app, {
    document: { getElementById: element }, window: { __TAURI__: { core: { invoke } } },
    setTimeout, clearTimeout
  });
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
