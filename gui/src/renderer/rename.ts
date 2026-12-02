/** The label to save from a rename field, or null when there is nothing to save. */
export function renamedLabel(text: string, current: string): string | null {
  const label = text.trim();
  return label && label !== current ? label : null;
}
