import { Link } from '@inertiajs/react';
import type { ComponentProps } from 'react';

const VARIANTS = {
    primary: 'border-night bg-orange text-night',
    solid: 'border-ink bg-ink text-page',
    quiet: 'border-ink',
    /** On a block of colour. */
    bare: 'border-current',
    danger: 'border-alert bg-alert text-page',
};

type Variant = { variant?: keyof typeof VARIANTS };

const classesOf = (variant: keyof typeof VARIANTS) =>
    `outline-block inline-flex min-h-[46px] items-center justify-center gap-2 px-4 font-bold disabled:opacity-60 ${VARIANTS[variant]}`;

export function Button({ variant = 'solid', type = 'button', ...props }: ComponentProps<'button'> & Variant) {
    return <button {...props} type={type} className={classesOf(variant)} />;
}

export function LinkButton({ variant = 'solid', ...props }: ComponentProps<typeof Link> & Variant) {
    return <Link {...props} className={classesOf(variant)} />;
}

/** For the end of a row. */
export function SmallButton({ type = 'button', ...props }: ComponentProps<'button'>) {
    return (
        <button
            {...props}
            type={type}
            className="inline-flex min-h-9 items-center gap-1.5 rounded border-2 border-current px-3 text-sm font-bold disabled:opacity-60"
        />
    );
}
