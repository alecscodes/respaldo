import type { ReactNode } from 'react';

import type { AppState } from '@/types';

export type SignName = AppState | 'kept' | 'trash';

export const WORDS: Record<SignName, string> = {
    done: 'Done',
    warnings: 'Done with warnings',
    failed: 'Failed',
    missing: 'Missing',
    recording: 'Recording',
    kept: 'Kept',
    trash: 'In the trash',
};

const mark = {
    stroke: 'var(--color-page)',
    strokeWidth: 2.2,
    fill: 'none',
    strokeLinecap: 'round',
    strokeLinejoin: 'round',
} as const;

const SHAPES: Record<SignName, ReactNode> = {
    done: (
        <>
            <circle cx="10" cy="10" r="9" fill="currentColor" />
            <path d="M6 10.300l2.7 2.700L14 7.5" {...mark} />
        </>
    ),
    warnings: (
        <>
            <path d="M10 1.500L19 18H1z" fill="currentColor" stroke="currentColor" strokeLinejoin="round" />
            <path d="M10 7v5M10 15h.01" {...mark} />
        </>
    ),
    failed: (
        <>
            <rect x="1.5" y="1.5" width="17" height="17" rx="3" fill="currentColor" />
            <path d="M6.5 6.500l7 7M13.5 6.500l-7 7" {...mark} />
        </>
    ),
    missing: (
        <circle cx="10" cy="10" r="7.5" fill="none" stroke="currentColor" strokeWidth="2.2" strokeDasharray="3 3" />
    ),
    recording: (
        <>
            <circle cx="10" cy="10" r="8" fill="none" stroke="currentColor" strokeWidth="2.2" />
            <circle cx="10" cy="10" r="4" fill="currentColor" />
        </>
    ),
    kept: (
        <>
            <circle cx="10" cy="10" r="9" fill="currentColor" />
            <path
                d="M7 5h6l-.6 4 1.6 1.600V12H6v-1.400L7.6 9zM10 12v4"
                fill="var(--color-page)"
                stroke="var(--color-page)"
            />
        </>
    ),
    trash: (
        <>
            <circle cx="10" cy="10" r="8" fill="none" stroke="currentColor" strokeWidth="2.2" />
            <path d="M6 10h8" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" />
        </>
    ),
};

/** Every state has its own shape, so that it can be seen without colour. */
export function Sign({ name, isLabelled = false }: { name: SignName; isLabelled?: boolean }) {
    return (
        <svg
            className="size-5 shrink-0"
            viewBox="0 0 20 20"
            role="img"
            aria-label={WORDS[name]}
            aria-hidden={isLabelled}
        >
            {SHAPES[name]}
        </svg>
    );
}
