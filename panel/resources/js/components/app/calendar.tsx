import { useState } from 'react';

import { Sign, type SignName, WORDS } from '@/components/sign';
import { SmallButton } from '@/components/ui/button';
import { useDates } from '@/lib/format';
import type { Backup } from '@/types';

const WEEKDAYS = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];

const COLOURS: Partial<Record<SignName, string>> = {
    done: 'bg-mint',
    warnings: 'bg-yellow',
    kept: 'bg-lilac',
    trash: 'bg-sand',
};

/** What matters most on a day with several backups. */
const signOf = (backups: Backup[]): SignName => {
    if (backups.some((backup) => backup.keep)) return 'kept';
    if (backups.every((backup) => backup.trashed !== null)) return 'trash';
    return backups.some((backup) => backup.warnings) ? 'warnings' : 'done';
};

const monthName = (month: Date) =>
    new Intl.DateTimeFormat('en-GB', { month: 'long', year: 'numeric', timeZone: 'UTC' }).format(month);

type Props = { backups: Backup[]; todayIs: 'missing' | 'failed' | undefined; onPick: (date: string) => void };

/** One month. All dates are counted in UTC here, because the days already come in the time zone of the user. */
export function Calendar({ backups, todayIs, onPick }: Props) {
    const { date } = useDates();
    const today = date(Date.now());
    const [month, setMonth] = useState(`${today.slice(0, 7)}-01`);
    const byDate = Map.groupBy(backups, (backup) => date(backup.time_ms));

    const first = new Date(month);
    const days = new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth() + 1, 0)).getUTCDate();
    const move = (months: number) =>
        setMonth(
            new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth() + months, 1)).toISOString().slice(0, 10),
        );

    return (
        <section aria-label="Calendar" className="grid gap-3">
            <div className="flex items-center gap-2">
                <h2 className="heading flex-1 text-xl" aria-live="polite">
                    {monthName(first)}
                </h2>
                <SmallButton onClick={() => move(-1)} aria-label="The month before">
                    ←
                </SmallButton>
                <SmallButton
                    onClick={() => move(1)}
                    disabled={month.slice(0, 7) >= today.slice(0, 7)}
                    aria-label="The month after"
                >
                    →
                </SmallButton>
            </div>
            <div className="grid grid-cols-7 gap-[5px]">
                {WEEKDAYS.map((weekday) => (
                    <b key={weekday} className="text-center text-sm text-muted">
                        {weekday}
                    </b>
                ))}
                {Array.from({ length: days }, (_, index) => {
                    const day = `${month.slice(0, 8)}${String(index + 1).padStart(2, '0')}`;
                    const made = byDate.get(day);
                    const sign = made === undefined ? undefined : signOf(made);
                    const classes = 'grid aspect-[1.25] place-items-center content-center gap-0.5 rounded font-bold';
                    const start = index === 0 ? { gridColumnStart: ((first.getUTCDay() + 6) % 7) + 1 } : undefined;
                    if (sign !== undefined) {
                        return (
                            <button
                                key={day}
                                type="button"
                                style={start}
                                onClick={() => onPick(day)}
                                aria-label={`${index + 1}: ${WORDS[sign]}`}
                                className={`${classes} ${COLOURS[sign]} scheme-light text-ink`}
                            >
                                {index + 1}
                                {sign !== 'done' && <Sign name={sign} isLabelled />}
                            </button>
                        );
                    }
                    const isBad = day === today && todayIs !== undefined;
                    return (
                        <span
                            key={day}
                            style={start}
                            className={`${classes} ${isBad ? 'border-[2.5px] border-dashed border-alert text-alert' : 'text-muted'}`}
                        >
                            {index + 1}
                            {isBad && <Sign name={todayIs} />}
                        </span>
                    );
                })}
            </div>
        </section>
    );
}
