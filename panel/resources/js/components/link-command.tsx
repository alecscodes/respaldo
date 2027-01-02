import { CopyBox } from '@/components/copy-box';

/**
 * What to run on a machine. The vault has the same public address as this page. The token is a variable, because
 * other users of the machine can see the options of a command.
 */
export function LinkCommand({ token }: { token?: string }) {
    const start = token === undefined ? '' : `RESPALDO_TOKEN=${token} `;
    return <CopyBox text={`${start}respaldo link ${window.location.origin}`} />;
}
