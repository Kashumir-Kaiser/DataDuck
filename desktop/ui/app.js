'use strict';
const el = id => document.getElementById(id);
const invoke = (cmd, args = {}) => window.__TAURI__.core.invoke(cmd, args);
let selection = { count: 0, automatic: '' };
let manual = '';
let locked = false;
let published = null;
let revision = 0;
let debounce;
let validating = false;
let validationPending = false;

function controls() {
  for (const id of ['choose','add','clear','newReport','openDashboard','openProject','showFolder']) el(id).disabled = locked;
  for (const id of ['change','name']) el(id).disabled = locked || !selection.count;
  el('create').disabled = true;
  el('projectName').disabled = locked || Boolean(published?.unavailable);
  el('createProject').disabled = el('projectName').disabled;
}

function invalidateValidation() {
  ++revision;
  clearTimeout(debounce);
  validationPending = false;
  el('create').disabled = true;
}

async function validate() {
  if (locked || !selection.count || published) return;
  if (validating) {
    validationPending = true;
    return;
  }
  validating = true;
  try {
    do {
      validationPending = false;
      const current = revision;
      let problem = '';
      try { await invoke('validate', { name: manual }); }
      catch (e) { problem = String(e); }
      if (current === revision) {
        el('nameError').textContent = problem;
        el('name').setAttribute('aria-invalid', String(Boolean(problem)));
        el('create').disabled = Boolean(problem);
      }
    } while (validationPending);
  } finally { validating = false; }
}

function drawSelection(value) {
  selection = value;
  const any = value.count > 0;
  el('choose').hidden = any;
  el('selection').hidden = !any;
  el('count').textContent = value.count.toLocaleString() + (value.count === 1 ? ' file selected' : ' files selected');
  el('preview').textContent = value.preview.join(' · ') + (value.count > value.preview.length ? ' …' : '');
  el('folder').textContent = value.folder || 'Choose files first';
  el('name').placeholder = value.automatic;
  el('name').value = manual || value.automatic;
  el('nameError').textContent = '';
  el('form').hidden = false;
  el('result').hidden = true;
}

function drawResult(result) {
  published = result;
  el('form').hidden = true;
  el('result').hidden = false;
  el('report').textContent = result.name;
  el('totals').textContent = (result.partial ? 'Partial report · ' : '') +
    result.rows.toLocaleString() + (result.rows === 1 ? ' accepted row' : ' accepted rows') +
    (result.rejected_rows ? ' · ' + result.rejected_rows.toLocaleString() + (result.rejected_rows === 1 ? ' rejected row' : ' rejected rows') : '') +
    (result.skipped ? ' · ' + result.skipped.toLocaleString() + (result.skipped === 1 ? ' skipped source' : ' skipped sources') : '');
  el('projectName').value = result.project_name;
  el('projectError').textContent = result.unavailable || '';
  el('export').hidden = Boolean(result.project);
  el('projectReady').hidden = !result.project;
  el('projectTitle').textContent = result.project_name + '.pbip';
  el('release').textContent = (result.project || result.unavailable) ? 'Temporary data released.' : 'New report releases temporary data.';
  el('report').focus();
}

async function action(fn) {
  if (locked) return;
  locked = true;
  invalidateValidation();
  controls();
  el('error').textContent = '';
  try { await fn(); }
  catch (e) { el('error').textContent = String(e); }
  finally { locked = false; controls(); await validate(); }
}

const stages = { ReadingWorkbook: 'Reading workbook', ReadingText: 'Reading delimited file', Profiling: 'Profiling table',
  WritingHtml: 'Writing dashboard', PlanningProject: 'Planning Power BI project', WritingFacts: 'Writing table', PublishingProject: 'Publishing project' };
async function runJob(command, name, initial) {
  el('busy').hidden = false;
  el('progress').textContent = initial;
  el('cancel').disabled = false;
  let active = true;
  let timer;
  async function poll() {
    try {
      const status = await invoke('phase');
      if (active && status && !el('cancel').disabled) {
        const counts = status.counts ? ' ' + status.counts.join(' of ') : '';
        el('progress').textContent = stages[status.phase] + counts;
      }
    } finally { if (active) timer = setTimeout(poll, 250); }
  }
  timer = setTimeout(poll, 250);
  try { drawResult(await invoke(command, { name })); }
  catch (e) {
    const target = command === 'project' ? 'projectError' : 'nameError';
    el(target).textContent = String(e);
    if (command === 'create') el('error').textContent = String(e);
  } finally { active = false; clearTimeout(timer); el('busy').hidden = true; }
}

for (const id of ['choose','add','change']) el(id).onclick = () => action(async () => {
  const value = await invoke('choose', { folder: id === 'change' });
  drawSelection(value);
  setTimeout(() => (value.count ? el('add') : el('choose')).focus(), 0);
});
for (const id of ['newReport','clear']) el(id).onclick = () => action(async () => {
  const value = await invoke('reset');
  published = null;
  manual = '';
  drawSelection(value);
  setTimeout(() => el('choose').focus(), 0);
});
el('name').oninput = event => {
  manual = event.target.value;
  invalidateValidation();
  debounce = setTimeout(validate, 150);
};
el('name').onblur = () => { if (!manual) el('name').value = selection.automatic; };
el('form').onsubmit = event => {
  event.preventDefault();
  if (!el('create').disabled) action(() => runJob('create', manual, 'Preparing dashboard'));
};
el('createProject').onclick = () => action(() => runJob('project', el('projectName').value, 'Planning Power BI project'));
el('cancel').onclick = async () => {
  el('cancel').disabled = true;
  el('progress').textContent = 'Cancelling…';
  await invoke('cancel');
};
for (const [id,target] of [['openDashboard','dashboard'],['openProject','project'],['showFolder','folder']]) {
  el(id).onclick = () => action(() => invoke('open', { target }));
}
