import { useEffect, useSyncExternalStore } from 'react';

import { ask, Problem } from '@/lib/request';

const PAGE = 1000;
const RETRY_MS = 10_000;

type List<T> = { items: T[]; isComplete: boolean; isLoading: boolean; problem?: Problem };

const EMPTY: List<never> = { items: [], isComplete: false, isLoading: false };

/** By address. What is in a backup never changes, so it is only asked for once. */
const lists = new Map<string, List<unknown>>();
const listeners = new Set<() => void>();

const put = (address: string, list: List<unknown>) => {
    lists.set(address, list);
    for (const listener of listeners) listener();
};

const subscribe = (listener: () => void) => {
    listeners.add(listener);
    return () => {
        listeners.delete(listener);
        if (listeners.size === 0) lists.clear();
    };
};

/** Gets the next page, unless it is on its way or there is none. */
export async function loadMore(address: string) {
    const list = lists.get(address) ?? EMPTY;
    if (list.isLoading || list.isComplete) return;
    put(address, { ...list, isLoading: true });
    try {
        const more = await ask<unknown[]>(`${address}&skip=${list.items.length}`);
        put(address, { items: [...list.items, ...more], isComplete: more.length < PAGE, isLoading: false });
    } catch (error) {
        put(address, { ...list, isLoading: false, problem: error as Problem });
    }
}

/** A long list, of which `loadMore` gets the rest. After a problem it asks again, for as long as it is shown. */
export function useList<T>(address: string): List<T> {
    const list = useSyncExternalStore(subscribe, () => (lists.get(address) ?? EMPTY) as List<T>);
    const { problem, items } = list;

    useEffect(() => {
        if (items.length === 0 && problem === undefined) void loadMore(address);
        if (problem === undefined) return;
        const timer = setTimeout(() => void loadMore(address), RETRY_MS);
        return () => clearTimeout(timer);
    }, [address, items, problem]);

    return list;
}
