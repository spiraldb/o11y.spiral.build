import type { ReactNode } from "react";

import "./query-bar.css";

/** An active filter, shown as a removable token in the query field. */
export interface QueryToken {
  id: string;
  name: string;
  operator: string;
  value: string;
  clear: () => void;
}

/**
 * The explorer's query field: the search icon, one token per active filter, then the free-text
 * input passed as `children`. Tokens wrap onto further lines rather than squeezing the text.
 */
export function QueryField({
  tokens,
  onEdit,
  children,
}: {
  tokens: QueryToken[];
  /** Opens the filter editor; a token's label calls it. */
  onEdit: () => void;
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
            onClick={onEdit}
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
      {children}
    </div>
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
