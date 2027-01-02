import { usePage } from '@inertiajs/react';

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
export const BYTES_PER_MB = 1024 ** 2;
export const MB_PER_GB = 1024;

export function formatBytes(bytes: number): string {
    const power = Math.min(Math.floor(Math.log2(Math.max(bytes, 1)) / 10), UNITS.length - 1);
    const value = bytes / 1024 ** power;
    return `${value >= 100 || power === 0 ? Math.round(value) : Math.round(value * 10) / 10} ${UNITS[power]}`;
}

export function countOf(count: number, one: string, many = `${one}s`): string {
    return `${count} ${count === 1 ? one : many}`;
}

/** Such as `48 minutes`. */
export function formatDuration(seconds: number): string {
    if (seconds < 90) return 'about a minute';
    const minutes = seconds / 60;
    return minutes < 90 ? `${Math.round(minutes)} minutes` : `${Math.round(minutes / 60)} hours`;
}

/** The name without the account, such as `site` for `alex.site`. */
export function nameOf(id: string): string {
    return id.slice(id.indexOf('.') + 1);
}

/** When the vault deletes for good what was removed or put in the trash so long ago. */
export const endOfTrash = (ageMs: number) => Date.now() - ageMs + 7 * 24 * 3600 * 1000;

const formatIn = (timeZone: string, options: Intl.DateTimeFormatOptions) => (moment: number | string) =>
    new Intl.DateTimeFormat('en-GB', { timeZone, ...options }).format(new Date(moment));

/** Moments on the clock of the user, wherever the browser is. */
export function useDates() {
    const timeZone = usePage().props.user?.time_zone ?? 'UTC';
    return {
        time: formatIn(timeZone, { hour: '2-digit', minute: '2-digit' }),
        day: formatIn(timeZone, { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' }),
        moment: formatIn(timeZone, {
            day: 'numeric',
            month: 'short',
            year: 'numeric',
            hour: '2-digit',
            minute: '2-digit',
        }),
        /** Such as 2026-12-31, to compare and to count with. */
        date: (moment: number | string) => new Date(moment).toLocaleDateString('sv-SE', { timeZone }),
    };
}
