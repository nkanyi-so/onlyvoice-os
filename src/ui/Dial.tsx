// A small segmented control: one choice pressed at a time. Each segment is
// a real button, so Tab reaches it and Space or Enter presses it.
export type DialOption<T extends string> = {
  value: T;
  label: string;
  disabled?: boolean;
  /** Said to screen readers and shown on hover when the option is off. */
  why?: string;
};

export function Dial<T extends string>({
  label,
  options,
  value,
  onPick,
  size = "regular",
}: {
  label: string;
  options: Array<DialOption<T>>;
  value: T | null;
  onPick: (value: T) => void;
  size?: "regular" | "compact";
}) {
  return (
    <div role="group" aria-label={label} className={`dial dial-${size}`}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          aria-pressed={o.value === value}
          disabled={o.disabled}
          title={o.disabled ? o.why : undefined}
          onClick={() => onPick(o.value)}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}
