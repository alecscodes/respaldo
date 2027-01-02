import { router, usePage } from '@inertiajs/react';
import { useEffect, useState } from 'react';

import { SmallButton } from '@/components/ui/button';

/**
 * What the last action did. It stays in view, because the button can be far down on the page, and also when only a
 * part of the page is loaded again, until the next action. The live region is there before the text, or a screen reader would not say it.
 */
export function Toast() {
    const { flash } = usePage();
    const [last, setLast] = useState(flash);
    const [isClosed, setIsClosed] = useState(false);
    useEffect(() => router.on('start', ({ detail }) => detail.visit.only.length === 0 && setIsClosed(true)), []);
    if (flash.toast !== undefined && flash !== last) {
        setLast(flash);
        setIsClosed(false);
    }
    const isShown = last.toast !== undefined && !isClosed;
    return (
        <div
            className={
                isShown
                    ? 'outline-block sticky top-3 z-10 mb-6 flex scheme-light items-center gap-4 bg-mint px-4 py-3 text-ink'
                    : undefined
            }
        >
            <p role="status" className="flex-1 font-semibold">
                {isShown && last.toast}
            </p>
            {isShown && <SmallButton onClick={() => setIsClosed(true)}>Close</SmallButton>}
        </div>
    );
}
