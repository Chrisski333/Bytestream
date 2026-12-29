/** State of dialogs, notifications and dragging. */
import { t, translateDynamic, type TranslationKey } from './i18n/index.svelte';
import type { ConflictPolicy, CoreError, TrustPrompt } from './types';

/** Dialogs are shown one after the other by `Dialogs.svelte`. */
export type DialogRequest =
  | { type: 'confirm'; text: string; action: string; resolve: (value: boolean) => void }
  | {
      type: 'prompt';
      title: string;
      label: string;
      hint: string;
      value: string;
      /** Hides the input, for passwords. */
      secret: boolean;
      resolve: (value: string | null) => void;
    }
  | { type: 'trust'; prompt: TrustPrompt; resolve: (value: boolean) => void }
  | { type: 'conflict'; count: number; resolve: (value: ConflictPolicy | null) => void };

/** Labels of the input fields that the engine names in `invalidInput` errors. */
const fieldLabels: Record<string, TranslationKey> = {
  host: 'connect.host',
  username: 'connect.username',
  name: 'files.name',
  folder: 'downloads.folder',
  checksum: 'downloads.checksum',
};

export interface Toast {
  id: number;
  title: string;
  detail: string;
}

export interface MenuItem {
  label: string;
  action: () => void;
  danger?: boolean;
  disabled?: boolean;
}

class UiState {
  dialogs = $state<DialogRequest[]>([]);
  toasts = $state<Toast[]>([]);
  menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  /** Files being dragged from one list to the other. */
  drag = $state<{ from: 'local' | 'remote'; label: string; x: number; y: number } | null>(null);
  private nextToast = 0;

  confirm(text: string, action: string): Promise<boolean> {
    return new Promise((resolve) => this.dialogs.push({ type: 'confirm', text, action, resolve }));
  }

  prompt(title: string, label: string, value = '', hint = ''): Promise<string | null> {
    return new Promise((resolve) =>
      this.dialogs.push({ type: 'prompt', title, label, hint, value, secret: false, resolve }),
    );
  }

  password(hint: string): Promise<string | null> {
    const [title, label] = [t('queue.passwordTitle'), t('connect.password')];
    return new Promise((resolve) =>
      this.dialogs.push({ type: 'prompt', title, label, hint, value: '', secret: true, resolve }),
    );
  }

  trust(prompt: TrustPrompt): Promise<boolean> {
    return new Promise((resolve) => this.dialogs.push({ type: 'trust', prompt, resolve }));
  }

  conflict(count: number): Promise<ConflictPolicy | null> {
    return new Promise((resolve) => this.dialogs.push({ type: 'conflict', count, resolve }));
  }

  /** Shows an error for a few seconds. */
  showError(error: unknown): void {
    const { code, detail } = toCoreError(error);
    const id = this.nextToast++;
    const field = code === 'invalidInput' ? fieldLabels[detail] : undefined;
    this.toasts.push({ id, title: errorText(code), detail: field ? t(field) : detail });
    setTimeout(() => this.dismiss(id), 10_000);
  }

  dismiss(id: number): void {
    this.toasts = this.toasts.filter((toast) => toast.id !== id);
  }

  /** Runs an action and shows its error, if any. Returns whether it succeeded. */
  async attempt(action: () => Promise<unknown>): Promise<boolean> {
    try {
      await action();
      return true;
    } catch (error) {
      this.showError(error);
      return false;
    }
  }
}

export const ui = new UiState();

/** Makes sure that anything thrown has the structure of an engine error. */
export function toCoreError(error: unknown): CoreError {
  if (typeof error === 'object' && error !== null && 'code' in error && 'detail' in error) {
    return error as CoreError;
  }
  return { code: 'internal', detail: String(error) };
}

export function errorText(code: string): string {
  return translateDynamic(`error.${code}`, []) || t('error.internal');
}
