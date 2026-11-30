import { Navigate, type RouteObject } from 'react-router';
import { AppShell } from './components/AppShell';
import { Admin } from './pages/Admin';
import { AppAuthorize } from './pages/AppAuthorize';
import { Home } from './pages/Home';
import { Invite } from './pages/Invite';
import { Privacy, Terms } from './pages/Legal';
import { Login } from './pages/Login';
import { NotFound } from './pages/NotFound';
import { Room } from './pages/Room';
import { Settings } from './pages/Settings';
import { SignUp } from './pages/SignUp';

export const routes: RouteObject[] = [
  {
    element: <AppShell />,
    children: [
      { index: true, element: <Home /> },
      { path: 'login', element: <Login /> },
      { path: 'signup', element: <SignUp /> },
      { path: 'app/authorize', element: <AppAuthorize /> },
      { path: 'settings', element: <Settings /> },
      // Friends used to be a page; it is now a panel that opens over any page.
      { path: 'friends', element: <Navigate to="/?friends" replace /> },
      { path: 'r/:slug', element: <Room /> },
      { path: 'i/:token', element: <Invite /> },
      { path: 'admin', element: <Admin /> },
      { path: 'privacy', element: <Privacy /> },
      { path: 'terms', element: <Terms /> },
      { path: '*', element: <NotFound /> },
    ],
  },
];
