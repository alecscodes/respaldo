import { type KeyboardEvent, type ReactNode, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';

import { Icon } from '@/components/icon';
import type { Look } from '@/lib/files';

const ROW = 56;
/** Browsers cannot make an element of any height. Above this, the list moves faster than the finger. */
const MAX_HEIGHT = 15_000_000;

export type Row = Look & {
    name: string;
    /** Under the name. */
    more?: ReactNode;
    end?: ReactNode;
    /** `covered` when the folder around it is chosen. Without it the row cannot be chosen. */
    choice?: 'no' | 'yes' | 'covered';
};

type Props = {
    label: string;
    count: number;
    rowAt: (index: number) => Row;
    /** Whether there are more than `count`. */
    hasMore: boolean;
    onEnd: () => void;
    onOpen: (index: number) => void;
    onChoose?: (index: number) => void;
    onUp?: () => void;
};

/**
 * A list of any length, of which only the visible rows are on the page. The focus stays on the list itself, so it
 * cannot be lost with a row that is scrolled away.
 */
export function Rows({ label, count, rowAt, hasMore, onEnd, onOpen, onChoose, onUp }: Props) {
    const id = useId();
    const area = useRef<HTMLDivElement>(null);
    const [top, setTop] = useState(0);
    const [height, setHeight] = useState(0);
    const [active, setActive] = useState(0);

    useLayoutEffect(() => {
        const observer = new ResizeObserver(([entry]) => setHeight(entry.contentRect.height));
        if (area.current) observer.observe(area.current);
        return () => observer.disconnect();
    }, []);

    const total = count * ROW;
    const shownTotal = Math.min(total, MAX_HEIGHT);
    const ratio = shownTotal > height ? (total - height) / (shownTotal - height) : 1;
    const offset = top * ratio;
    const first = Math.max(Math.floor(offset / ROW) - 5, 0);
    const end = Math.min(Math.ceil((offset + height) / ROW) + 5, count);
    const isNearEnd = hasMore && end > count - 200;

    useEffect(() => {
        if (isNearEnd) onEnd();
    }, [isNearEnd, onEnd]);

    const moveTo = (index: number) => {
        const next = Math.min(Math.max(index, 0), count - 1);
        setActive(next);
        const seen = Math.min(Math.max(offset, (next + 1) * ROW - height), next * ROW);
        area.current?.scrollTo({ top: seen / ratio });
    };

    const page = Math.max(Math.floor(height / ROW) - 1, 1);
    const keys: Record<string, (() => void) | undefined> = {
        ArrowDown: () => moveTo(active + 1),
        ArrowUp: () => moveTo(active - 1),
        PageDown: () => moveTo(active + page),
        PageUp: () => moveTo(active - page),
        Home: () => moveTo(0),
        End: () => moveTo(count - 1),
        Enter: () => onOpen(active),
        ' ': onChoose && (() => onChoose(active)),
        Backspace: onUp,
    };
    const press = (event: KeyboardEvent) => {
        const action = event.ctrlKey || event.metaKey || event.altKey ? undefined : keys[event.key];
        if (action === undefined || count === 0) return;
        event.preventDefault();
        action();
    };

    const rows = Array.from({ length: Math.max(end - first, 0) }, (_, place) => first + place);
    return (
        <div
            ref={area}
            role="grid"
            aria-label={label}
            aria-rowcount={hasMore ? -1 : count}
            aria-multiselectable={onChoose !== undefined}
            aria-activedescendant={count > 0 ? `${id}-${active}` : undefined}
            tabIndex={0}
            onKeyDown={press}
            onScroll={(event) => setTop(event.currentTarget.scrollTop)}
            className="group relative h-[max(320px,calc(100dvh-340px))] overflow-y-auto rounded"
        >
            <div role="rowgroup" style={{ height: shownTotal }}>
                {rows.map((index) => {
                    const { icon, colour, name, more, end: last, choice } = rowAt(index);
                    const isChosen = choice === 'yes' || choice === 'covered';
                    const colours = isChosen
                        ? 'rounded scheme-light bg-yellow text-ink'
                        : 'hover:rounded hover:bg-soft';
                    const ring =
                        index === active ? 'group-focus-visible:outline-[3px] -outline-offset-[3px] outline-ink' : '';
                    return (
                        <div
                            key={index}
                            id={`${id}-${index}`}
                            role="row"
                            aria-rowindex={index + 1}
                            aria-selected={choice === undefined ? undefined : isChosen}
                            onClick={() => {
                                setActive(index);
                                onOpen(index);
                            }}
                            style={{ height: ROW, transform: `translateY(${top + index * ROW - offset}px)` }}
                            className={`absolute inset-x-0 top-0 flex cursor-pointer items-center gap-3 border-b-2 border-soft px-2 ${colours} ${ring}`}
                        >
                            {onChoose !== undefined && (
                                <span
                                    role="gridcell"
                                    onClick={(event) => event.stopPropagation()}
                                    className={`grid ${choice === undefined ? 'invisible' : ''}`}
                                >
                                    <input
                                        type="checkbox"
                                        tabIndex={-1}
                                        aria-label={`Choose ${name}`}
                                        checked={isChosen}
                                        disabled={choice === 'covered'}
                                        onChange={() => {
                                            setActive(index);
                                            onChoose(index);
                                        }}
                                    />
                                </span>
                            )}
                            <span className={`${colour} grid size-9 shrink-0 place-items-center rounded text-night`}>
                                <Icon name={icon} />
                            </span>
                            <span role="gridcell" className="flex-1 leading-tight">
                                <b className="block truncate" title={name}>
                                    {name}
                                </b>
                                {more !== undefined && <span className="block truncate text-sm">{more}</span>}
                            </span>
                            <span role="gridcell" className="text-right text-sm whitespace-nowrap">
                                {last}
                            </span>
                        </div>
                    );
                })}
            </div>
        </div>
    );
}
