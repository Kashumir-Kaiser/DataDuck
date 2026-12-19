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
  for (const id of ['choose','add','clear','newReport','openDashboard','openProject','showFolder',
                    'clean','cleanName','back','csv','showClean']) el(id).disabled = locked;
  for (const id of ['change','name']) el(id).disabled = locked || !selection.count;
  el('create').disabled = true;
  el('projectName').disabled = locked || Boolean(published?.unavailable);
  el('createProject').disabled = el('projectName').disabled;
  el('xlsx').disabled = locked || Boolean(published?.cleaning?.xlsx_error);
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

function count(value, label) {
  return value.toLocaleString() + ' ' + label + (value === 1 ? '' : 's');
}

function totals(result, includeAccepted = true) {
  const parts = [];
  if (result.partial) parts.push('Partial report');
  if (includeAccepted) parts.push(count(result.rows, 'accepted row'));
  if (result.rejected_rows) parts.push(count(result.rejected_rows, 'rejected row'));
  if (result.skipped) parts.push(count(result.skipped, 'skipped source'));
  return parts.join(' · ');
}

function showPreview(visible) {
  el('result').hidden = visible;
  el('cleanPreview').hidden = !visible;
  el('back').hidden = !visible;
}

function drawPreview(result) {
  const summary = result.cleaning;
  showPreview(true);
  el('cleanSummary').textContent = summary.cleaned.toLocaleString() + ' of ' + count(summary.rows, 'row') + ' kept';
  el('omissions').hidden = !result.partial;
  el('omissions').textContent = totals(result, false) + ' · See the dashboard’s source audit.';
  for (const id of ['duplicates','empty','nulls','invalid','trimmed','ambiguous']) {
    el(id).textContent = summary[id].toLocaleString();
  }
  el('ambiguous').className = summary.ambiguous ? 'notice' : '';
  el('cleanName').value = result.clean_name;
  el('cleanHint').textContent = summary.tables === 1
    ? 'The file extension is added automatically.'
    : count(summary.tables, 'table') + ' · One workbook or a folder with one CSV per table.';
  el('xlsxError').textContent = summary.xlsx_error || '';
  el('excelHint').hidden = Boolean(summary.xlsx_error);
  el('xlsx').className = summary.xlsx_error ? '' : 'primary';
  el('csv').className = summary.xlsx_error ? 'primary' : '';
  el('saved').hidden = !result.saved;
  el('savedPath').textContent = result.saved ? 'Saved ' + result.saved : '';
  el(result.saved ? 'savedPath' : 'cleanSummary').focus();
}

function drawResult(result, command) {
  published = result;
  el('form').hidden = true;
  if (command === 'clean' || command === 'save_clean') return drawPreview(result);
  showPreview(false);
  el('report').textContent = result.name;
  el('totals').textContent = totals(result);
  if (command === 'create') el('projectName').value = result.project_name;
  el('projectError').textContent = result.unavailable || '';
  el('export').hidden = Boolean(result.project);
  el('createProject').hidden = Boolean(result.project);
  for (const id of ['projectTitle','openProject','showFolder']) el(id).hidden = !result.project;
  el('projectTitle').textContent = result.project_name + '.pbip';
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
  WritingHtml: 'Writing dashboard', PlanningProject: 'Planning Power BI project', WritingFacts: 'Writing table',
  PublishingProject: 'Publishing project', Cleaning: 'Cleaning table', WritingClean: 'Saving cleaned table' };
async function runJob(command, args, initial) {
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
  try { drawResult(await invoke(command, args), command); }
  catch (e) {
    const target = command === 'project' ? 'projectError' : 'error';
    el(target).textContent = String(e);
    el(target).scrollIntoView({ block: 'nearest' });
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
  if (!el('create').disabled) return action(() => runJob('create', { name: manual }, 'Preparing dashboard'));
};
el('createProject').onclick = () => action(() => runJob('project', { name: el('projectName').value }, 'Planning Power BI project'));
el('clean').onclick = () => action(() => {
  if (!published.cleaning) return runJob('clean', {}, 'Checking for duplicates and missing values');
  showPreview(true);
  el('cleanSummary').focus();
});
el('back').onclick = () => action(() => {
  showPreview(false);
  el('report').focus();
});
for (const format of ['xlsx','csv']) {
  el(format).onclick = () => action(() => runJob('save_clean', { format, name: el('cleanName').value }, 'Saving cleaned data'));
}
el('cancel').onclick = async () => {
  el('cancel').disabled = true;
  el('progress').textContent = 'Cancelling…';
  await invoke('cancel');
};
for (const [id,target] of [['openDashboard','dashboard'],['openProject','project'],['showFolder','folder'],['showClean','cleanFolder']]) {
  el(id).onclick = () => action(() => invoke('open', { target }));
}
