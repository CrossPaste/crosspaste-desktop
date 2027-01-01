import { useEffect, useId, useRef } from "react";
import { AlertTriangle } from "lucide-react";
import { useI18n } from "@/shared/i18n/use-i18n";

interface Props {
  open: boolean;
  isHeuristic?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * Accessible native `<dialog>` secondary confirmation before allowing the Chrome
 * extension to keep syncing alongside a detected same-machine native Desktop app.
 */
export function ConfirmOverrideDialog({
  open,
  isHeuristic = false,
  onConfirm,
  onCancel,
}: Props) {
  const t = useI18n();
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

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      aria-describedby={descId}
      onClose={handleClose}
      className="m-auto w-[min(92vw,360px)] rounded-2xl bg-m3-surface text-m3-on-surface p-0 shadow-xl ring-1 ring-m3-outline-variant/60"
    >
      <div className="flex flex-col gap-3 p-5">
        <div className="flex items-start gap-3">
          <div className="flex items-center justify-center w-9 h-9 rounded-xl bg-m3-error-container text-m3-error shrink-0">
            <AlertTriangle size={18} aria-hidden="true" />
          </div>
          <div className="flex-1 min-w-0 flex flex-col gap-1">
            <h1
              id={titleId}
              className="text-sm font-semibold text-m3-on-surface leading-snug"
            >
              {t("desktop_conflict_confirm_title")}
            </h1>
            <p
              id={descId}
              className="text-xs text-m3-on-surface-variant leading-relaxed"
            >
              {t("desktop_conflict_confirm_body")}
            </p>
          </div>
        </div>

        <p className="text-[11px] text-m3-on-surface-variant bg-m3-surface-container rounded-lg px-3 py-2 leading-relaxed">
          {t(
            isHeuristic
              ? "desktop_conflict_heuristic_resume_hint"
              : "desktop_conflict_auto_resume_hint",
          )}
        </p>

        <form method="dialog" className="flex items-center justify-end gap-2 pt-1">
          <button
            type="submit"
            value="cancel"
            autoFocus
            className="min-h-[32px] px-3 py-1.5 rounded-lg text-xs font-medium bg-m3-surface-container-high text-m3-on-surface hover:bg-m3-outline-variant/50 transition-colors"
          >
            {t("desktop_conflict_confirm_cancel")}
          </button>
          <button
            type="submit"
            value="confirm"
            className="min-h-[32px] px-3 py-1.5 rounded-lg text-xs font-medium bg-m3-error text-white hover:opacity-90 transition-opacity"
          >
            {t("desktop_conflict_confirm_proceed")}
          </button>
        </form>
      </div>
    </dialog>
  );
}
