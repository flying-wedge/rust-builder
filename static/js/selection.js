/**
 * Pure helpers for the bulk-selection set. Keeping these separate makes the
 * table, the bulk bar and the tests agree on the same rules.
 */

/** @param {Iterable<number>} ids */
export function idSet(ids) {
  return new Set(Array.from(ids, Number).filter((id) => Number.isFinite(id)));
}

/**
 * @param {Set<number>} selection
 * @param {number} id
 * @param {boolean} selected
 * @returns {Set<number>}
 */
export function toggleSelected(selection, id, selected) {
  const next = new Set(selection);
  const numericId = Number(id);
  if (selected) {
    next.add(numericId);
  } else {
    next.delete(numericId);
  }
  return next;
}

/**
 * @param {Iterable<number>} ids
 * @param {boolean} selected
 * @returns {Set<number>}
 */
export function setSelected(ids, selected) {
  return selected ? idSet(ids) : new Set();
}

/**
 * Keep only ids that are still present in the loaded rows.
 *
 * @param {Set<number>} selection
 * @param {Iterable<number>} visibleIds
 */
export function pruneSelection(selection, visibleIds) {
  const visible = idSet(visibleIds);
  return new Set(Array.from(selection).filter((id) => visible.has(id)));
}

/**
 * @param {Iterable<number>} visibleIds
 * @param {Set<number>} selection
 */
export function selectionState(visibleIds, selection) {
  const ids = Array.from(idSet(visibleIds));
  const selectedCount = ids.filter((id) => selection.has(id)).length;
  return {
    count: selectedCount,
    all: ids.length > 0 && selectedCount === ids.length,
    some: selectedCount > 0 && selectedCount < ids.length,
  };
}
