import { useState } from 'react';

import { SmallButton } from '@/components/ui/button';

/** A command or an address to copy. */
export function CopyBox({ text }: { text: string }) {
    const [isCopied, setIsCopied] = useState(false);

    const copy = async () => {
        await navigator.clipboard.writeText(text);
        setIsCopied(true);
        setTimeout(() => setIsCopied(false), 2000);
    };

    return (
        <div className="outline-block flex flex-wrap items-center gap-3 bg-page p-3">
            <code className="min-w-40 flex-1 text-sm wrap-anywhere">{text}</code>
            {/* A browser only allows this on a safe connection. The text can always be selected. */}
            {window.isSecureContext && (
                <SmallButton onClick={() => void copy()}>
                    <span aria-live="polite">{isCopied ? 'Copied' : 'Copy'}</span>
                </SmallButton>
            )}
        </div>
    );
}
