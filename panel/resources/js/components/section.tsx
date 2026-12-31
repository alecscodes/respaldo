import { type ReactNode, useId } from 'react';

export function Section({ title, children }: { title: string; children: ReactNode }) {
    const id = useId();
    return (
        <section aria-labelledby={id} className="grid content-start gap-4">
            <h2 id={id} className="heading text-xl">
                {title}
            </h2>
            {children}
        </section>
    );
}
