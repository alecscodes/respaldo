import type { ReactNode } from 'react';

type Props = { name: string; share: number; isDone?: boolean; children: ReactNode; actions?: ReactNode };

export function Progress({ name, share, isDone = false, children, actions }: Props) {
    const percent = Math.floor(share * 100);
    return (
        <li className="grid gap-1.5">
            <div className="flex items-end gap-3 font-bold">
                <span className="flex-1 break-words">{name}</span>
                <span>{percent}%</span>
            </div>
            <div
                role="progressbar"
                aria-label={name}
                aria-valuenow={percent}
                className="outline-block h-[22px] overflow-hidden"
            >
                <div className={`${isDone ? 'bg-mint' : 'bg-orange'} h-full`} style={{ width: `${percent}%` }} />
            </div>
            <div className="flex flex-wrap items-center gap-2">
                <div className="min-w-52 flex-1 text-sm">{children}</div>
                {actions}
            </div>
        </li>
    );
}
