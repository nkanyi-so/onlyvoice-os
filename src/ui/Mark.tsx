// The OnlyVoice mark: a ring with one bar. The same shape as the app icon.
export function Mark({ size = 26 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 26 26"
      role="img"
      aria-label="OnlyVoice mark"
      className="mark"
    >
      <circle
        cx="13"
        cy="13"
        r="9.5"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.8"
      />
      <rect
        x="11.7"
        y="8.4"
        width="2.6"
        height="9.2"
        rx="1.3"
        fill="var(--accent)"
      />
    </svg>
  );
}
