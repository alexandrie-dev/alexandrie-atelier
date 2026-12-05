import { createRoot } from 'react-dom/client';
import '@fontsource-variable/inter';
import { followApprovalTheme } from '../../styles/approval-theme';
import '../../styles/tokens.css';
import { ApprovalWindow } from './ApprovalWindow';

followApprovalTheme();
createRoot(document.getElementById('root')!).render(<ApprovalWindow />);
