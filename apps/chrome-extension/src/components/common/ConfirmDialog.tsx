import { useEffect, useId, useRef } from "react";
import { AlertTriangle, HelpCircle } from "lucide-react";

interface Props {
  open: boolean;
  title: string;
  description: string;
  note?: string;
  confirmLabel: string;
  cancelLabel: string;
  tone?: "danger" | "primary";
  busy?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * Reusable accessible native `<dialog>` confirmation modal.
 * Follows native modal semantics (no redundant `role="dialog"` / `aria-modal`,
 * `autofocus` on the safe Cancel action, `returnValue` reset on close).
 */
export function ConfirmDialog({
  open,
  title,
  description,
  note,
  confirmLabel,
  cancelLabel,
  tone = "danger",
  busy = false,
  onConfirm,
  onCancel,
}: Props) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const titleId = useId();
  const descId = useId();

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (open && !dialog.open) {
      dialog.showModal();
    } else if (!open && dialog.open) {
      dialog.close();
    }
  }, [open]);

  const handleClose = () => {
    const dialog = dialogRef.current;
    const returnValue = dialog?.returnValue ?? "";
    if (dialog) {
      dialog.returnValue = "";
    }
    if (returnValue === "confirm") {
      onConfirm();
    } else {
      onCancel();
    }
  };

  const isDanger = tone === "danger";

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      aria-describedby={descId}
      onClose={handleClose}
      className="m-auto w-[min(92vw,340px)] rounded-2xl bg-m3-surface text-m3-on-surface p-0 shadow-xl ring-1 ring-m3-outline-variant/60"
    >
      <div className="flex flex-col gap-3 p-5">
        <div className="flex items-start gap-3">
          <div
            className={`flex items-center justify-center w-9 h-9 rounded-xl shrink-0 ${
              isDanger
                ? "bg-m3-error-container text-m3-error"
                : "bg-m3-primary-container text-m3-primary"
            }`}
          >
            {isDanger ? (
              <AlertTriangle size={18} aria-hidden="true" />
            ) : (
              <HelpCircle size={18} aria-hidden="true" />
            )}
          </div>
          <div className="flex-1 min-w-0 flex flex-col gap-1">
            <h1
              id={titleId}
              className="text-sm font-semibold text-m3-on-surface leading-snug"
            >
              {title}
            </h1>
            <p
              id={descId}
              className="text-xs text-m3-on-surface-variant leading-relaxed"
            >
              {description}
            </p>
          </div>
        </div>

        {note && (
          <p className="text-[11px] text-m3-on-surface-variant bg-m3-surface-container rounded-lg px-3 py-2 leading-relaxed">
            {note}
          </p>
        )}

        <form method="dialog" className="flex items-center justify-end gap-2 pt-1">
          <button
            type="submit"
            value="cancel"
            autoFocus
            disabled={busy}
            className="min-h-[32px] px-3 py-1.5 rounded-lg text-xs font-medium bg-m3-surface-container-high text-m3-on-surface hover:bg-m3-outline-variant/50 transition-colors disabled:opacity-50"
          >
            {cancelLabel}
          </button>
          <button
            type="submit"
            value="confirm"
            disabled={busy}
            className={`min-h-[32px] px-3 py-1.5 rounded-lg text-xs font-medium text-white hover:opacity-90 transition-opacity disabled:opacity-50 ${
              isDanger ? "bg-m3-error" : "bg-m3-primary"
            }`}
          >
            {confirmLabel}
          </button>
        </form>
      </div>
    </dialog>
  );
}
