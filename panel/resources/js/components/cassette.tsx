import type { ReactNode } from 'react';

const TEETH = [0, 60, 120, 180, 240, 300];

const Reel = ({ x, fill }: { x: number; fill: number }) => (
    <>
        <circle cx={x} cy="50" r={18 + 28 * fill} fill="#6b4a35" />
        <circle cx={x} cy="50" r="15" className="fill-white" />
        {TEETH.map((angle) => (
            <path
                key={angle}
                d={`M${x + 9.5} 50h5.5`}
                transform={`rotate(${angle} ${x} 50)`}
                className="stroke-night"
                strokeWidth="4.5"
            />
        ))}
    </>
);

/** The tape moves from the right reel to the left one as the space is used. Without a limit it is only a picture. */
export function Cassette({ colour, used, children }: { colour: string; used?: number; children: ReactNode }) {
    const left = used ?? 0.3;
    return (
        <div className={`${colour} rounded-big scheme-light border-[2.5px] border-ink p-3.5 text-ink`}>
            <div className="outline-block bg-page px-4 py-3.5">{children}</div>
            <svg
                className="mx-auto mt-3 block w-full max-w-[380px] rounded-[10px] bg-night"
                viewBox="0 0 300 100"
                role="img"
                aria-hidden={used === undefined}
                aria-label={`${Math.round(left * 100)}% of the tape is used`}
            >
                <path d={`M85 ${68 + 30 * left}L215 ${68 + 30 * (1 - left)}`} stroke="#6b4a35" strokeWidth="3" />
                <Reel x={85} fill={left} />
                <Reel x={215} fill={1 - left} />
            </svg>
        </div>
    );
}

export function CassetteLine({ name, children }: { name: string; children: ReactNode }) {
    return (
        <div className="mt-2 flex flex-wrap justify-between gap-x-3 border-t-2 border-ink/15 pt-2">
            <dt>{name}</dt>
            <dd className="font-bold">{children}</dd>
        </div>
    );
}
