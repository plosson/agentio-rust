// Who can use what, as the Access view of Machines: machines across, profiles down.
// A cell gives or removes access. On narrow screens access is changed from each machine's page.

VIEWS.access = () => {
  const now = Date.now();
  const keys = [...state.keys].sort((a, b) => a.name.localeCompare(b.name));
  const rows = groupProfiles(filteredRows(state.rows), displayName).flatMap((g) => g.rows);
  const head = pageHead({ path: [{ href: '#machines', label: 'Machines' }], title: 'Access' });
  if (keys.length === 0) return html`${head}${emptyState('No machines yet. Connect one first.', html`<a class="button" href="#connect">Connect a machine</a>`)}`;
  if (state.rows.length === 0) return html`${head}${emptyState('No profiles yet. Profiles are added from a terminal on the hub.', html`<a class="button" href="#add">See how to add one</a>`)}`;

  return html`${head}
    <div class="phone-only-view"><p>Change access from each machine’s page.</p><ul class="list">${keys.map((k) => machineItem(k, now))}</ul></div>
    <div class="wide-only-view">
      <p class="muted">Click a cell to give or remove access. A machine can write only if neither it nor the profile is read-only.</p>
      ${filterBox(rows.length, state.rows.length)}
      ${rows.length === 0 ? noMatch() : html`<div class="table-box"><table class="grid">
        <thead><tr><th scope="col">Profile</th>${keys.map((k) => html`<th scope="col" class="center"><a href="${routeHash({ view: 'machine', id: k.id })}">${k.name}</a>${k.readOnly ? html`<br><span class="small">read-only</span>` : ''}</th>`)}</tr></thead>
        <tbody>${rows.map((r) => html`<tr>
          <th scope="row"><a href="${routeHash({ view: 'profile', ref: refOf(r) })}">${profileLabel(r)}</a>${r.readOnly ? html` <span class="muted small">read-only</span>` : ''}</th>
          ${keys.map((k) => {
            const cell = accessCell(k, r);
            const pending = state.accessEdits.get(k.id)?.has(refOf(r));
            const label = `${cell === 'None' ? 'Give' : 'Remove'} ${k.name} ${cell === 'None' ? 'access to' : 'from'} ${refOf(r)}`;
            return html`<td class="cell ${cell.toLowerCase()}"><button data-action="toggle-cell" data-id="${k.id}" data-ref="${refOf(r)}" aria-label="${label}" title="${label}" ${pending ? raw('disabled') : ''}>${cell}</button></td>`;
          })}
        </tr>`)}</tbody>
      </table></div>`}
    </div>`;
};

// A scope PATCH replaces the entire list. Process clicks for each machine
// in order, deriving the next list from the last confirmed edit. Keep the
// intended action so a background refresh cannot turn a removal into a grant.
ACTIONS['toggle-cell'] = async (el) => {
  const { id, ref } = el.dataset;
  const key = keyById(id);
  if (!key) return;
  const dashboard = state;
  const edits = dashboard.accessEdits.get(id) ?? new Map();
  if (edits.has(ref)) return;
  edits.set(ref, !scopeIncludes(key, ref));
  el.disabled = true;
  if (dashboard.accessEdits.has(id)) return;
  dashboard.accessEdits.set(id, edits);
  try {
    for (const [target, grant] of edits) {
      if (state !== dashboard || !(await applyAccess(id, target, grant, edits))) break;
      edits.delete(target);
    }
  } finally {
    dashboard.accessEdits.delete(id);
    if (state === dashboard && currentRoute().view === 'access') render();
  }
};

async function applyAccess(id, ref, grant, edits) {
  const key = keyById(id);
  if (!key || !rowByRef(ref) || scopeIncludes(key, ref) === grant) return true;
  const change = toggleScope(key, ref, allRefs());
  if ('error' in change) {
    toast(change.error, 'error', { href: routeHash({ view: 'machine', id }), label: 'Revoke instead' });
    return true;
  }
  const res = await api(`/ui/api/keys/${encodeURIComponent(id)}`, { method: 'PATCH', body: JSON.stringify({ allowedProfiles: change.allowedProfiles }) });
  if (res.lost) return false;
  if (!res.ok) {
    // A lost reply can leave the actual scope unknown. Do not send a
    // replacement list based on the last known state in that case.
    toast(edits.size > 1 ? `${res.error} Remaining changes cancelled. Refresh and retry.` : res.error, 'error');
    return false;
  }
  storeKey(res.body);
  const now = res.body.allowedProfiles.includes(ref);
  toast(now ? `${key.name} can use ${ref}` : `${key.name} can no longer use ${ref}`);
  return true;
}
