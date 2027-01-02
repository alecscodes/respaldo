import { usePage } from '@inertiajs/react';

/** What the last action did. The live region is there before the text, or a screen reader would not say it. */
export function Toast() {
    const { toast } = usePage().flash;
    return (
        <div role="status">
            {toast !== undefined && (
                <p className="outline-block mb-6 scheme-light bg-mint px-4 py-3 font-semibold text-ink">{toast}</p>
            )}
        </div>
    );
}
