/** A lighter with its lid flipped open. The flame is out while the tracker is unreachable. */
export function Mark({ size, lit }: { size: number; lit: boolean }) {
  return (
    <svg className="mark" data-lit={lit} width={size} height={size} viewBox="0 0 32 32" aria-hidden="true">
      <path d="M5 16h11.4L14 30.5H2.6z" />
      <path d="m17.8 14.8 6-9.7 5 3.1-6 9.7z" />
      <path className="flame" d="M9 13.6C5 10.4 7.4 6 12.6 1c.3 3.9 3.8 8 .6 12.6z" />
    </svg>
  );
}
