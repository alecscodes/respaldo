import { useSyncExternalStore } from 'react';

const wide = window.matchMedia('(min-width: 80rem)');

const subscribe = (listener: () => void) => {
    wide.addEventListener('change', listener);
    return () => wide.removeEventListener('change', listener);
};

/** Whether there is room for three columns, as with `xl:`. */
export const useIsWide = () => useSyncExternalStore(subscribe, () => wide.matches);
