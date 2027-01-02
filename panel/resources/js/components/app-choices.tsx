import { usePage } from '@inertiajs/react';

import { Choice } from '@/components/ui/field';

type Props = { chosen: string[]; onChange: (apps: string[]) => void };

/** Which apps a machine may use. */
export function AppChoices({ chosen, onChange }: Props) {
    const apps = usePage().props.shelf?.apps.filter((app) => app.backups.removed_ms === null) ?? [];
    const toggle = (name: string) =>
        onChange(chosen.includes(name) ? chosen.filter((other) => other !== name) : [...chosen, name]);

    if (apps.length === 0) return null;
    return (
        <fieldset className="grid gap-2">
            <legend className="mb-1 font-bold">Apps it may use</legend>
            {apps.map(({ name }) => (
                <Choice key={name} type="checkbox" checked={chosen.includes(name)} onChange={() => toggle(name)}>
                    {name}
                </Choice>
            ))}
            <p className="text-sm text-muted">
                It reads their backups and adds to them. It can always make new apps of its own.
            </p>
        </fieldset>
    );
}
