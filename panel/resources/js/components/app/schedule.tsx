import { router, usePage } from '@inertiajs/react';
import { type SubmitEvent, useState } from 'react';

import { Section } from '@/components/section';
import { Button, SmallButton } from '@/components/ui/button';
import { FieldError } from '@/components/ui/field';

const INPUT = 'outline-block inline-block min-h-[46px] scheme-light bg-yellow px-2 text-ink';

/** The schedule is one sentence, in which the coloured words can be changed. */
export function Schedule({ app, at }: { app: string; at: string[] }) {
    const { errors } = usePage().props;
    const [times, setTimes] = useState(at);
    const [isSaving, setIsSaving] = useState(false);

    const save = (event: SubmitEvent) => {
        event.preventDefault();
        router.put(
            `/apps/${app}/schedule`,
            { at: times },
            { preserveScroll: true, onStart: () => setIsSaving(true), onFinish: () => setIsSaving(false) },
        );
    };

    return (
        <Section title="Schedule">
            <form onSubmit={save} className="grid justify-items-start gap-4">
                <p className="heading text-2xl leading-[1.9]">
                    Record {app}{' '}
                    <select
                        aria-label="How often"
                        className={INPUT}
                        value={times.length > 0 ? 'daily' : 'never'}
                        onChange={(event) => setTimes(event.target.value === 'daily' ? ['03:00'] : [])}
                    >
                        <option value="daily">every day</option>
                        <option value="never">only when I ask</option>
                    </select>
                    {times.map((time, index) => (
                        <span key={index} className="whitespace-nowrap">
                            {index === 0 ? ' at ' : ' and '}
                            <input
                                type="time"
                                required
                                aria-label={`Time ${index + 1}`}
                                className={INPUT}
                                value={time}
                                onChange={(event) => setTimes(times.with(index, event.target.value))}
                            />
                        </span>
                    ))}
                    .
                </p>
                {Object.entries(errors)
                    .filter(([field]) => field.startsWith('at'))
                    .map(([field, error]) => (
                        <FieldError key={field}>{error}</FieldError>
                    ))}
                <div className="flex flex-wrap items-center gap-3">
                    <Button type="submit" variant="primary" disabled={isSaving}>
                        Save
                    </Button>
                    {times.length > 0 && times.length < 24 && (
                        <SmallButton onClick={() => setTimes([...times, '15:00'])}>Add a time</SmallButton>
                    )}
                    {times.length > 1 && (
                        <SmallButton onClick={() => setTimes(times.slice(0, -1))}>Remove the last time</SmallButton>
                    )}
                </div>
                <p className="text-sm text-muted">The times are on the clock of the machine.</p>
            </form>
        </Section>
    );
}
