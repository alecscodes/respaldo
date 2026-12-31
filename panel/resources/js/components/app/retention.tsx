import { router, usePage } from '@inertiajs/react';
import { type SubmitEvent, useState } from 'react';

import { ConfirmedAction } from '@/components/confirmed-action';
import { Section } from '@/components/section';
import { Button } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { countOf } from '@/lib/format';
import type { Retention } from '@/types';

/** The ready-made choices come first, and the numbers of the user last. */
export type Preview = { retention: Retention; trash: number[] };

const NAMES = ['A little', 'Balanced', 'A lot', 'My own numbers'];
const FIELDS = [
    { name: 'daily', label: 'Days', min: 1 },
    { name: 'weekly', label: 'Weeks', min: 0 },
    { name: 'monthly', label: 'Months', min: 0 },
] as const;

const isSame = (one: Retention, other: Retention) => FIELDS.every(({ name }) => one[name] === other[name]);
const keepsLess = (chosen: Retention, current: Retention) => FIELDS.some(({ name }) => chosen[name] < current[name]);

export function sentenceOf({ daily, weekly, monthly }: Retention): string {
    const parts = [
        countOf(daily, 'day'),
        weekly > 0 && countOf(weekly, 'week'),
        monthly > 0 && countOf(monthly, 'month'),
    ];
    return parts.filter(Boolean).join(', ');
}

type Props = { app: string; current: Retention; previews: Preview[] };

export function RetentionChoice({ app, current, previews }: Props) {
    const { errors } = usePage().props;
    const own = previews.length - 1;
    const [chosen, setChosen] = useState(() => {
        const preset = previews.slice(0, own).findIndex(({ retention }) => isSame(retention, current));
        return preset === -1 ? own : preset;
    });
    const [numbers, setNumbers] = useState(current);
    const [isConfirming, setIsConfirming] = useState(false);
    const retention = chosen === own ? numbers : previews[chosen].retention;
    const action = `/apps/${app}/retention`;

    const choose = (index: number) => {
        setChosen(index);
        if (index === own) preview(numbers);
    };
    const preview = (changed: Retention) => {
        setNumbers(changed);
        router.get(`/apps/${app}`, changed, {
            only: ['previews'],
            preserveState: true,
            preserveScroll: true,
            replace: true,
        });
    };
    const save = (event: SubmitEvent) => {
        event.preventDefault();
        if (keepsLess(retention, current)) {
            setIsConfirming(true);
        } else {
            router.put(action, retention, { preserveScroll: true });
        }
    };

    return (
        <Section title="How much to keep">
            <form onSubmit={save} className="grid justify-items-start gap-4">
                <fieldset className="w-full">
                    <legend className="sr-only">How much to keep</legend>
                    {previews.map(({ retention, trash }, index) => (
                        <label
                            key={NAMES[index]}
                            className={`flex items-center gap-3.5 border-b-2 border-soft px-3 py-[13px] ${chosen === index ? 'rounded scheme-light bg-yellow text-ink' : ''}`}
                        >
                            <input
                                type="radio"
                                name="retention"
                                checked={chosen === index}
                                onChange={() => choose(index)}
                            />
                            <span className="flex-1">
                                <b className="heading block">{NAMES[index]}</b>
                                {index === own ? '' : sentenceOf(retention)}
                            </span>
                            {(index !== own || chosen === own) && (
                                <b className="text-right text-sm">
                                    {trash.length === 0
                                        ? 'nothing to the trash'
                                        : `${countOf(trash.length, 'backup')} to the trash`}
                                </b>
                            )}
                        </label>
                    ))}
                </fieldset>
                {chosen === own && (
                    <div className="grid w-full grid-cols-3 gap-3">
                        {FIELDS.map(({ name, label, min }) => (
                            <Field
                                key={name}
                                label={label}
                                type="number"
                                min={min}
                                max={366}
                                required
                                value={numbers[name]}
                                onChange={(event) => preview({ ...numbers, [name]: event.target.valueAsNumber || 0 })}
                                error={errors[name]}
                            />
                        ))}
                    </div>
                )}
                <p className="text-sm text-muted">
                    The last 3 good backups and those you keep never go to the trash by themselves.
                </p>
                <Button type="submit" variant="primary" disabled={isSame(retention, current)}>
                    Save
                </Button>
            </form>
            {isConfirming && (
                <ConfirmedAction
                    title="Keep less?"
                    button="Keep less"
                    method="put"
                    action={action}
                    data={retention}
                    onClose={() => setIsConfirming(false)}
                >
                    <p>
                        {app} keeps {sentenceOf(retention)} from now on.{' '}
                        {countOf(previews[chosen].trash.length, 'backup goes', 'backups go')} to the trash, and nothing
                        is deleted for good earlier than in 7 days.
                    </p>
                </ConfirmedAction>
            )}
        </Section>
    );
}
