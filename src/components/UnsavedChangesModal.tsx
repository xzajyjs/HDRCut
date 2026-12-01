import React from 'react';
import { AlertTriangle, Save, Trash2, X } from 'lucide-react';
import { useI18n } from '../i18n';

interface UnsavedChangesModalProps {
  open: boolean;
  fileNames: string[];
  onSaveAndClose: () => void;
  onDiscardAndClose: () => void;
  onCancel: () => void;
}

export const UnsavedChangesModal: React.FC<UnsavedChangesModalProps> = ({
  open,
  fileNames,
  onSaveAndClose,
  onDiscardAndClose,
  onCancel,
}) => {
  const { t } = useI18n();

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 bg-black/80 backdrop-blur-sm flex items-center justify-center p-5 select-none"
      onClick={onCancel}
    >
      <div
        className="w-full max-w-[440px] bg-[#0e121b] border border-amber-500/35 rounded-2xl shadow-2xl overflow-hidden"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="px-5 py-4 border-b border-white/[0.08] bg-[#141926] flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="w-8 h-8 rounded-xl bg-amber-500/15 border border-amber-400/35 text-amber-300 flex items-center justify-center shrink-0">
              <AlertTriangle className="w-4 h-4" />
            </div>
            <div className="text-sm font-semibold text-white truncate">{t('unsaved.title')}</div>
          </div>
          <button
            type="button"
            onClick={onCancel}
            className="h-7 w-7 rounded-lg bg-white/[0.06] hover:bg-white/[0.14] text-zinc-300 flex items-center justify-center cursor-pointer shrink-0"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="px-5 py-4 space-y-3">
          <p className="text-xs text-zinc-300 leading-relaxed">{t('unsaved.desc')}</p>

          {fileNames.length > 0 && (
            <div className="p-2.5 rounded-xl bg-black/35 border border-white/[0.07] space-y-1 max-h-28 overflow-y-auto">
              {fileNames.map((name, i) => (
                <div key={`${name}-${i}`} className="text-[11px] font-medium text-amber-200 truncate">
                  • {name}
                </div>
              ))}
            </div>
          )}
        </div>

        <div className="px-5 py-3.5 border-t border-white/[0.08] bg-[#121723] flex items-center justify-end gap-2">
          <button
            type="button"
            onClick={onCancel}
            className="h-8 px-3 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] border border-white/[0.08] text-xs font-medium text-zinc-300 cursor-pointer transition-colors"
          >
            {t('unsaved.cancel')}
          </button>
          <button
            type="button"
            onClick={onDiscardAndClose}
            className="h-8 px-3 rounded-lg bg-rose-500/15 hover:bg-rose-500/25 border border-rose-500/40 text-xs font-medium text-rose-200 flex items-center gap-1.5 cursor-pointer transition-colors"
          >
            <Trash2 className="w-3.5 h-3.5" />
            <span>{t('unsaved.discard')}</span>
          </button>
          <button
            type="button"
            onClick={onSaveAndClose}
            className="h-8 px-3.5 rounded-lg bg-emerald-500 hover:bg-emerald-400 text-slate-950 text-xs font-semibold flex items-center gap-1.5 cursor-pointer transition-colors shadow-lg shadow-emerald-500/20"
          >
            <Save className="w-3.5 h-3.5" />
            <span>{t('unsaved.saveAndClose')}</span>
          </button>
        </div>
      </div>
    </div>
  );
};
