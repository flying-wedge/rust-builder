/**
 * Pure helpers for bulk actions. The server accepts at most 200 ids per
 * request, but a selection can span pages, so the UI chunks it.
 */

export const BULK_CHUNK_SIZE = 200;

/**
 * Normalize and split selected ids into request-sized chunks.
 *
 * @param {Iterable<number>} ids
 * @param {number} [size]
 * @returns {number[][]}
 */
export function chunkIds(ids, size = BULK_CHUNK_SIZE) {
  const numeric = Array.from(ids, Number).filter((id) => Number.isFinite(id));
  if (numeric.length === 0) {
    return [];
  }

  const width = Number.isInteger(size) && size > 0 ? size : BULK_CHUNK_SIZE;
  const chunks = [];
  for (let index = 0; index < numeric.length; index += width) {
    chunks.push(numeric.slice(index, index + width));
  }
  return chunks;
}

/**
 * Build a human-readable bulk result and flag whether anything failed.
 *
 * @param {{ updated?: number, missing?: number[], errors?: Array<{ id?: number, error?: string }> }} [result]
 */
export function bulkOutcomeSummary({ updated, missing, errors } = {}) {
  const updatedCount = Number(updated) || 0;
  const missingCount = Array.isArray(missing) ? missing.length : 0;
  const errorCount = Array.isArray(errors) ? errors.length : 0;
  const parts = [`${updatedCount} updated`];

  if (missingCount > 0) {
    parts.push(`${missingCount} missing`);
  }
  if (errorCount > 0) {
    parts.push(`${errorCount} failed`);
  }

  return {
    updated: updatedCount,
    missing: missingCount,
    failed: errorCount,
    hasIssues: missingCount > 0 || errorCount > 0,
    text: `${parts.join(", ")}.`,
  };
}
