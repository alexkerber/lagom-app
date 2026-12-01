package app.lagommail.android

import org.junit.Assert.*
import org.junit.Test

class DebugLaunchTest {
    @Test fun releaseIgnoresDemoAndTheme() {
        assertEquals(DebugLaunch(), debugLaunch(debug = false, demo = "mail", theme = "dark"))
        assertEquals(DebugLaunch(), debugLaunch(debug = false, demo = "welcome", theme = "light"))
    }
    @Test fun reviewAccountOpensTheMailDemoAlsoInRelease() {
        assertEquals(DebugLaunch("mail"), debugLaunch(debug = false, demo = "welcome", theme = "dark", review = true))
        assertEquals("mail", debugLaunch(true, null, null, review = true).demo)
        assertEquals("a debug demo wins", "welcome", debugLaunch(true, "welcome", null, review = true).demo)
    }
    @Test fun debugTakesOnlyKnownDemos() {
        for (demo in listOf("mail", "welcome", "notifications", "calendar-google", "calendar-granted", "calendar-none", "compose-quote")) assertEquals(demo, debugLaunch(true, demo, null).demo)
        assertNull(debugLaunch(true, "anything", null).demo)
        assertNull("the quote always opens: no closed/open variants", debugLaunch(true, "compose-quote-open", null).demo)
        assertNull(debugLaunch(true, null, null).demo)
    }
    @Test fun deviceCalendarIsOfferedOnlyWithoutGoogleSignInAndOutsideFixtureDemos() {
        assertTrue(deviceCalendarOffered(googleSignIn = false, demo = null))
        assertFalse("Google's calendar stays where its sign-in works", deviceCalendarOffered(googleSignIn = true, demo = null))
        assertFalse("the demo's fixture calendar stands alone", deviceCalendarOffered(googleSignIn = false, demo = "mail"))
        assertTrue("Calendar's empty-state demos show what a store build shows", deviceCalendarOffered(googleSignIn = false, demo = "calendar-none"))
    }
    @Test fun debugThemeForcesLightOrDarkOtherwiseFollowsSystem() {
        assertEquals(true, debugLaunch(true, null, "dark").dark)
        assertEquals(false, debugLaunch(true, null, "light").dark)
        assertNull(debugLaunch(true, null, "blue").dark)
    }
}
