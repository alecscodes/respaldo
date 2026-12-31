import type { ReactNode } from 'react';

/** One line of a list. Lists have lines between them and no boxes around them. */
export function Row({ children }: { children: ReactNode }) {
    return <li className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b-2 border-soft px-1 py-3">{children}</li>;
}
