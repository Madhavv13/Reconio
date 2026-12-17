import { announce } from "./a11y";

/** Copies text and reads the outcome to screen-reader users (4.1.3). `what` names what was
 *  copied, such as "Arguments" or "3 URLs". Resolves to whether the copy worked. */
export async function copyText(text: string, what: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    announce(`${what} copied.`);
    return true;
  } catch {
    announce(`${what} could not be copied.`);
    return false;
  }
}
