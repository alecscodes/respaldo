import { type ComponentProps, type ReactNode, useId } from 'react';

type Labelled = { label: ReactNode; hint?: ReactNode; error?: string };

const CONTROL = 'outline-block block min-h-[46px] w-full bg-page px-3 aria-invalid:border-alert';

export function FieldError({ id, children }: { id?: string; children?: string }) {
    return (
        <p id={id} role="alert" className="font-semibold text-alert empty:hidden">
            {children}
        </p>
    );
}

/** What a control needs to be named, explained and marked as wrong. */
const useLabels = ({ hint, error }: Omit<Labelled, 'label'>) => {
    const id = useId();
    const described = [hint !== undefined && `${id}-hint`, error !== undefined && `${id}-error`]
        .filter(Boolean)
        .join(' ');
    return { id, 'aria-invalid': error !== undefined, 'aria-describedby': described || undefined };
};

const Labels = ({ id, label, hint, error, children }: Labelled & { id: string; children: ReactNode }) => (
    <div className="grid gap-1.5">
        <label htmlFor={id} className="font-bold">
            {label}
        </label>
        {children}
        {hint !== undefined && (
            <p id={`${id}-hint`} className="text-sm text-muted">
                {hint}
            </p>
        )}
        <FieldError id={`${id}-error`}>{error}</FieldError>
    </div>
);

export function Field({ label, hint, error, ...props }: ComponentProps<'input'> & Labelled) {
    const labels = useLabels({ hint, error });
    return (
        <Labels id={labels.id} label={label} hint={hint} error={error}>
            <input {...props} {...labels} className={CONTROL} />
        </Labels>
    );
}

export function SelectField({ label, hint, error, ...props }: ComponentProps<'select'> & Labelled) {
    const labels = useLabels({ hint, error });
    return (
        <Labels id={labels.id} label={label} hint={hint} error={error}>
            <select {...props} {...labels} className={CONTROL} />
        </Labels>
    );
}

/** The checkbox or radio button comes before its text. */
export function Choice({ children, error, ...props }: ComponentProps<'input'> & { error?: string }) {
    const labels = useLabels({ error });
    return (
        <div>
            <label className="flex items-start gap-3">
                <input {...props} {...labels} />
                <span>{children}</span>
            </label>
            <FieldError id={`${labels.id}-error`}>{error}</FieldError>
        </div>
    );
}
