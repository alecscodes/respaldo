import { router } from '@inertiajs/react';
import { useEffect } from 'react';

import type { App } from '@/types';

/** A backup is made now, or soon because somebody asked for one. */
export const isBusy = ({ running, backups }: App) => running !== null || backups.asked.length > 0;

/** Loads the shelf and one more prop every 15 seconds while something in them is about to change. */
export function usePollWhile(isWaiting: boolean, prop: string) {
    useEffect(
        () => (isWaiting ? router.poll(15_000, { only: ['shelf', prop] }).stop : undefined),
        [isWaiting, prop],
    );
}
