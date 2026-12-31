import { usePage } from '@inertiajs/react';

const COLOURS = ['bg-lilac', 'bg-blue', 'bg-mint', 'bg-yellow', 'bg-orange', 'bg-pink', 'bg-sand'];

/** Every app has the same colour on all pages, by its place in the alphabet. */
export function useColours(): (name: string) => string {
    const names = usePage().props.shelf?.apps.map((app) => app.name) ?? [];
    names.sort();
    return (name) => COLOURS[names.indexOf(name) % COLOURS.length] ?? 'bg-sand';
}
