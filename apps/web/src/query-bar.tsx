import type { KeyboardEvent, ReactNode } from "react";

import "./query-bar.css";

/** An active filter, shown as a removable token in the query field. */
export interface QueryToken {
  id: string;
  name: string;
  operator: string;
  value: string;
  clear: () => void;
  /** Edit this token in place; otherwise its label opens the filter editor. */
  edit?: () => void;
}

/** A filter being composed in the query field before it applies. */
export interface QueryDraft {
  name: string;
  operators: { value: string; label: string }[];
  operator: string;
  text: string;
  error?: string;
  onOperator: (operator: string) => void;
  onText: (text: string) => void;
  onApply: () => void;
  onCancel: () => void;
}

/**
 * The explorer's query field: the search icon, one token per active filter, then the free-text
 * input passed as `children`. Tokens wrap onto further lines rather than squeezing the text.
 */
export function QueryField({
  tokens,
  onEdit,
  draft,
  children,
}: {
  tokens: QueryToken[];
  /** Opens the filter editor; a token's label calls it. */
  onEdit: () => void;
  draft?: QueryDraft;
  children: ReactNode;
}) {
  return (
    <div className="query-field">
      <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <circle cx="7" cy="7" r="4.5" />
        <path d="M10.5 10.5L14 14" />
      </svg>
      {tokens.map((token) => (
        <span key={token.id} className="query-token">
          <button
            type="button"
            className="query-token-label"
            onClick={token.edit ?? onEdit}
            aria-label={`Edit ${token.name} filter`}
          >
            <span className="query-token-key">{token.name}</span>
            {token.operator ? ` ${token.operator} ` : " "}
            <b>{token.value}</b>
          </button>
          <button
            type="button"
            className="query-token-remove"
            aria-label={`Remove ${token.name} filter`}
            onClick={token.clear}
          >
            <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
              <path d="M4.5 4.5l7 7m0-7l-7 7" />
            </svg>
          </button>
        </span>
      ))}
      {draft ? <DraftToken draft={draft} /> : null}
      {children}
    </div>
  );
}

/** Enter applies the draft and Escape discards it; neither submits the search form. */
function DraftToken({ draft }: { draft: QueryDraft }) {
  const keys = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "Enter") {
      event.preventDefault();
      draft.onApply();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      draft.onCancel();
    }
  };
  return (
    <span
      className="query-token query-draft"
      role="group"
      aria-label={`New ${draft.name} filter`}
      data-invalid={draft.error ? "" : undefined}
      title={draft.error}
    >
      <span className="query-token-key">{draft.name}</span>
      {draft.operators.length > 1 ? (
        <select
          aria-label="Operator"
          value={draft.operator}
          onChange={(event) => draft.onOperator(event.target.value)}
          onKeyDown={keys}
        >
          {draft.operators.map(({ value, label }) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </select>
      ) : (
        <span> {draft.operators[0]?.label} </span>
      )}
      <input
        aria-label="Filter value"
        aria-invalid={draft.error ? true : undefined}
        aria-description={draft.error}
        value={draft.text}
        size={Math.max(4, Math.min(32, draft.text.length + 1))}
        spellCheck={false}
        autoFocus
        onChange={(event) => draft.onText(event.target.value)}
        onKeyDown={keys}
      />
      <button
        type="button"
        className="query-draft-apply"
        aria-label={`Apply ${draft.name} filter`}
        title="Apply (Enter)"
        onClick={draft.onApply}
      >
        <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
          <path d="M3.5 8.5l3 3 6-7" />
        </svg>
      </button>
      <button
        type="button"
        className="query-token-remove"
        aria-label={`Discard ${draft.name} filter`}
        title="Discard (Esc)"
        onClick={draft.onCancel}
      >
        <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
          <path d="M4.5 4.5l7 7m0-7l-7 7" />
        </svg>
      </button>
    </span>
  );
}

/** A clock-marked select for the explorer's time range, sized for the page header. */
export function TimeRange({ children }: { children: ReactNode }) {
  return (
    <label className="query-time">
      <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <circle cx="8" cy="8" r="6" />
        <path d="M8 4.5V8l2.5 1.5" />
      </svg>
      {children}
    </label>
  );
}
